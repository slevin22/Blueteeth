//! Blueteeth tray icon. See the library docs (`lib.rs`) and `README.md`.
//!
//! Usage: `blueteeth-tray [--demo] [--port N] [--open]`. `--demo` shows
//! made-up status (labelled as such) instead of asking the service.
//! `--open` opens the Blueteeth window (the Start menu's and the Linux app
//! menu's "Blueteeth" launcher; docs/packaging.md) and exits, except on Linux
//! when no tray icon is shown: then it stays as the tray. Set `RUST_LOG=debug`
//! for more detail.

#![forbid(unsafe_code)]
// No console window when started at sign-in; logs then go nowhere, as with
// any Windows tray program. Debug builds keep the console for development.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::error::Error;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth_tray::client::{Client, Stolen};
use blueteeth_tray::icon::{self, ICON_SIZE, IconKind};
use blueteeth_tray::menu_model::{self, Action, Entry};
use blueteeth_tray::notify::{MISSES_BEFORE_STOPPED, Notifier, Poll, Rules};
use blueteeth_tray::platform::{self, Said};
use blueteeth_tray::popup::Popup;
use blueteeth_tray::programs::{self, Area, Looker, Reports, Seen, Watch};
use blueteeth_tray::renewal::{RENEWED_VAR, Renewal};
use blueteeth_tray::settings::{self, Level, OpenOnStart, TraySettings, WindowMode};
use blueteeth_tray::status::{Ask, DEFAULT_PORT, ServiceState, Status};
use log::{debug, error, info, warn};
use softbuffer::{Context, Surface};
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId, WindowLevel};

// =============================================================================
// Constants
// =============================================================================

const USAGE: &str = "usage: blueteeth-tray [--demo] [--port N] [--open]";

/// How often the service is asked for its status.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How long `--open` waits for the service to answer, beyond its first try,
/// and how long it pauses between tries.
const OPEN_WAIT: Duration = Duration::from_secs(2);
const OPEN_RETRY: Duration = Duration::from_millis(500);

/// How long a stolen device can be given back from the pop-up, in seconds.
const GIVE_BACK_FOR: u32 = 12;
/// How long a change made from the tray menu outranks the window's old
/// choice while it reaches the service (a few polls).
const TRAY_CHANGE_GRACE: Duration = Duration::from_secs(6);

/// How long the pop-up of a quick switch stays.
const POPUP_FOR: Duration = Duration::from_secs(2);
/// How long to wait before asking for pop-ups again when the service doesn't
/// answer, or is too old to know them.
const POPUP_RETRY: Duration = Duration::from_secs(5);

/// The web page's route for the pairing screen (after the `#`).
const ADD_DEVICE_ROUTE: &str = "/add";

// =============================================================================
// Types
// =============================================================================

struct Options {
    demo: bool,
    port: u16,
    /// Open the window; show the tray icon only if [`platform::claim_tray`]
    /// says so.
    open: bool,
}

/// Polls in a row without an answer: a single one changes nothing, so one
/// slow reply doesn't flip the icon and the menu or drop the program watcher.
#[derive(Default)]
struct Misses(u32);

/// The "Start with Windows" choice from the window that couldn't be applied:
/// it isn't tried again until the choice changes.
#[derive(Default)]
struct Refused(Option<bool>);

/// Everything that wakes the event loop.
enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    State(ServiceState),
    /// The window's settings, read with the status while it answers.
    Settings(TraySettings),
    /// A quick switch moved devices.
    Popup(Popup),
    /// This program's file was replaced by a new version's.
    Renewed,
}

/// The quick switch pop-up on the screen.
struct PopupWindow {
    popup: Popup,
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
    until: Instant,
}

struct App {
    options: Options,
    client: Arc<Client>,
    proxy: EventLoopProxy<UserEvent>,
    tray: Option<TrayIcon>,
    state: ServiceState,
    autostart: bool,
    /// Until then, the window's choice is ignored: a change made from the
    /// tray menu is still on its way to the service.
    tray_change_until: Option<Instant>,
    /// The window's choice that Windows didn't take.
    refused: Refused,
    /// The screens, for what fills one.
    screens: Arc<Mutex<Vec<Area>>>,
    /// Whether the window's setting has been brought in line with what
    /// Windows has. Until then Windows wins: the setting's default (on)
    /// must not quietly add the tray to startup.
    synced: bool,
    /// Where the window opens ("Window opens in").
    window: WindowMode,
    /// Whether a window that is open already is shown instead.
    reuse_window: bool,
    /// Whether "Open the window when it starts" has been dealt with: once
    /// per tray start, at the first poll the service answers.
    start_handled: bool,
    /// Whether the Windows service is installed: the menu then has its
    /// Start, Stop and Restart.
    service: bool,
    /// Whether to end and start the new version of this program.
    renewed: bool,
    /// Whether the icon or its tooltip couldn't be changed (no taskbar yet,
    /// say): tried again at the next poll.
    icon_due: bool,
    /// Whether a question is on the screen.
    asking: Arc<AtomicBool>,
    popup: Option<PopupWindow>,
}

// =============================================================================
// Helpers
// =============================================================================

impl Misses {
    /// Takes in one poll; whether what it found should be shown and acted on.
    fn passes(&mut self, answered: bool) -> bool {
        self.0 = if answered {
            0
        } else {
            self.0.saturating_add(1)
        };
        answered || self.0 >= MISSES_BEFORE_STOPPED
    }
}

impl Refused {
    /// Whether `wanted` is the choice that already failed; any other one
    /// forgets the failure.
    fn blocks(&mut self, wanted: bool) -> bool {
        if self.0 != Some(wanted) {
            self.0 = None;
        }
        self.0.is_some()
    }
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options {
        demo: false,
        port: DEFAULT_PORT,
        open: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => options.demo = true,
            "--open" => options.open = true,
            "--port" => {
                options.port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .ok_or_else(|| format!("--port needs a port number\n{USAGE}"))?;
            }
            _ => return Err(format!("unknown argument {arg:?}\n{USAGE}")),
        }
    }
    Ok(options)
}

/// Opens the Blueteeth window (`--open`), once the service answers: without
/// it the page would be a dead one. What goes wrong is said in a
/// notification, as nobody sees this run's log.
fn open_window(port: u16) -> Result<(), Box<dyn Error>> {
    let client = Client::new(port);
    let up = || matches!(client.fetch(), ServiceState::Running(_));
    if !up() {
        let installed = platform::service_installed();
        if !installed {
            start_beside();
        }
        let until = Instant::now() + OPEN_WAIT;
        loop {
            thread::sleep(OPEN_RETRY);
            if up() {
                break;
            }
            if Instant::now() >= until {
                say_not_running(installed);
                return Err("Blueteeth isn't running".into());
            }
        }
    }
    let reuse = client.settings().is_none_or(|s| s.reuse_window);
    if reuse && platform::show_open_window().is_some() {
        return Ok(());
    }
    // The address holds the token, so it is never logged.
    let Some(url) = client.page(None) else {
        say_no_token();
        return Err("no window token".into());
    };
    platform::open_app_window(&url).inspect_err(|_| say_not_opened())?;
    Ok(())
}

/// Says that the service isn't running, and how to start it: from the menu
/// where it has the Service item (`service`).
fn say_not_running(service: bool) {
    let next = if service {
        "Right-click the tray icon, then choose Service and Start the service."
    } else {
        "Start the Blueteeth service, then try again."
    };
    say("Blueteeth isn't running", next);
}

fn say_not_opened() {
    say(
        "The Blueteeth window didn't open",
        "Check that a web browser is installed, then try again.",
    );
}

fn say_no_token() {
    say(
        "The Blueteeth window didn't open",
        "Blueteeth may be restarting. Try again in a moment.",
    );
}

fn say_autostart_unchanged() {
    say(
        "Start at sign-in wasn't changed",
        "Try again from the tray icon's menu.",
    );
}

/// Notes the tray's first start, so "first run only" means just that.
fn note_first_start() {
    if !settings::started_before() {
        if let Err(e) = settings::note_started() {
            warn!("couldn't note the tray's first start: {e}");
        }
    }
}

fn make_icon(kind: IconKind) -> Result<Icon, tray_icon::BadIcon> {
    Icon::from_rgba(icon::render(kind, ICON_SIZE), ICON_SIZE, ICON_SIZE)
}

/// Turns one model entry into a real menu item.
fn make_item(entry: &Entry) -> Result<Box<dyn IsMenuItem>, tray_icon::menu::Error> {
    Ok(match entry {
        Entry::Info(text) => Box::new(MenuItem::new(text, false, None)),
        Entry::Separator => Box::new(PredefinedMenuItem::separator()),
        Entry::Item {
            action,
            label,
            enabled,
        } => Box::new(MenuItem::with_id(action.id(), label, *enabled, None)),
        Entry::Check {
            action,
            label,
            checked,
            enabled,
        } => Box::new(CheckMenuItem::with_id(
            action.id(),
            label,
            *enabled,
            *checked,
            None,
        )),
        Entry::Submenu {
            label,
            enabled,
            entries,
        } => {
            let submenu = Submenu::new(label, *enabled);
            for child in entries {
                submenu.append(make_item(child)?.as_ref())?;
            }
            Box::new(submenu)
        }
    })
}

fn make_menu(entries: &[Entry]) -> Result<Menu, tray_icon::menu::Error> {
    let menu = Menu::new();
    for entry in entries {
        menu.append(make_item(entry)?.as_ref())?;
    }
    Ok(menu)
}

/// Shows each notification; failures are logged, not retried.
fn show(notices: Vec<blueteeth_tray::notify::Notice>) {
    for notice in notices {
        info!("notification: {}", notice.title);
        if let Err(e) = platform::show_notification(&notice.title, &notice.body) {
            warn!("couldn't show a notification: {e}");
        }
    }
}

/// Shows one notification; a failure is logged.
fn say(title: &str, body: &str) {
    info!("notification: {title}");
    if let Err(e) = platform::show_notification(title, body) {
        warn!("couldn't show a notification: {e}");
    }
}

/// Says that the device at `address` was stolen, with a button that gives it
/// back.
fn offer_back(client: &Client, address: &str, stolen: &Stolen) {
    let title = format!("{} plays here now", stolen.name);
    let text = format!("It played on {} before.", stolen.from);
    let said = platform::offer(
        &platform::Offer {
            title: &title,
            text: &format!("{title}. {text}"),
            yes: "Give back",
            no: "Keep here",
            after: "It stays here unless you give it back ({s} s).",
            seconds: GIVE_BACK_FOR,
            dialog: true,
        },
        &|| true,
    );
    match said {
        Ok(Said::Yes) => match client.give_back(address) {
            Ok(()) => info!("gave {address} back"),
            Err(why) => say(&format!("{} wasn't given back", stolen.name), &why),
        },
        Ok(Said::No | Said::Nothing) => {}
        Err(e) => {
            warn!("couldn't offer to give a device back: {e}");
            say(&title, &text);
        }
    }
}

/// Devices play on this PC (`server`) again: asks whether what `moved` away
/// should come back.
fn offer_return(client: &Client, server: &str, moved: &[String]) {
    let text = format!(
        "These played here before it was turned off:\n\n{}\n\nPlay them here again?",
        moved.join("\n")
    );
    let yes = match platform::ask("Play here again", &text) {
        Ok(yes) => yes,
        Err(e) => {
            warn!("couldn't ask about the devices that moved away: {e}");
            return; // the Network page still offers it
        }
    };
    if let Err(why) = client.bring_back(server, yes) {
        say("The devices weren't moved back", &why);
    }
}

/// As the tray starts: starts the service program beside it (a copy run
/// without the installer, on Windows) when it doesn't answer twice,
/// `POLL_INTERVAL` apart. An installed Windows service is left alone:
/// Windows starts it at boot, so one that is stopped was stopped by
/// somebody. Linux has systemd for that, and a development build has no
/// service beside the tray, so nothing happens there.
fn start_service_if_down(client: &Client) {
    if !cfg!(target_os = "windows") || matches!(client.fetch(), ServiceState::Running(_)) {
        return;
    }
    // The menu's Start brings a stopped one back.
    if platform::service_installed() {
        return;
    }
    thread::sleep(POLL_INTERVAL);
    if matches!(client.fetch(), ServiceState::Running(_)) {
        return;
    }
    start_beside();
}

/// Starts the service program beside the tray, if there is one.
fn start_beside() {
    match platform::start_service() {
        Ok(true) => info!("started the Blueteeth service"),
        Ok(false) => debug!("no service beside the tray to start"),
        Err(e) => warn!("couldn't start the Blueteeth service: {e}"),
    }
}

/// Asks the service for its status every `POLL_INTERVAL`, until the event
/// loop has gone, with the window's settings while it answers; the full
/// state too while notifications are on. In demo mode, sends the demo
/// status once instead.
fn start_polling(
    options: &Options,
    client: Arc<Client>,
    proxy: EventLoopProxy<UserEvent>,
    screens: Arc<Mutex<Vec<Area>>>,
) {
    if options.demo {
        let _ = proxy.send_event(UserEvent::State(ServiceState::Running(Status::demo())));
        return;
    }
    thread::spawn(move || {
        // Before anything else: this is the file that is running.
        let mut renewal = Renewal::of_this_program();
        start_service_if_down(&client);
        let mut noted = settings::told_version();
        let mut notifier = Notifier::knowing(noted.clone());
        let mut automations = Automations::new(&client, screens);
        let mut misses = Misses::default();
        // The service's defaults, until its settings are read.
        let mut rules = Rules {
            level: Level::default(),
            battery_warning: 20,
        };
        loop {
            if renewal.as_mut().is_some_and(Renewal::due) {
                let _ = proxy.send_event(UserEvent::Renewed);
                return;
            }
            let mut state = client.fetch();
            let running = matches!(state, ServiceState::Running(_));
            // Until a second miss, what was last shown stays.
            if misses.passes(running) {
                automations.follow(&mut state, &client);
                if proxy.send_event(UserEvent::State(state)).is_err() {
                    return; // the event loop has ended
                }
            }
            let mut detail = None;
            if running {
                if let Some(settings) = client.settings() {
                    rules = Rules {
                        level: settings.notifications,
                        battery_warning: settings.battery_warning,
                    };
                    if proxy.send_event(UserEvent::Settings(settings)).is_err() {
                        return;
                    }
                }
                if rules.level.any() {
                    detail = client.state_detail();
                }
            }
            let poll = if running {
                Poll::Answered(detail.as_ref())
            } else {
                Poll::Unreachable
            };
            show(notifier.observe(poll, rules, Instant::now()));
            if let Some(version) = notifier
                .told_version()
                .filter(|v| noted.as_deref() != Some(v))
            {
                if let Err(e) = settings::note_version(version) {
                    warn!("can't note that version {version} was told: {e}");
                }
                noted = Some(version.to_owned());
            }
            thread::sleep(POLL_INTERVAL);
        }
    });
}

/// The automations' part on this PC: their questions and notifications, and
/// the programs they go by. Those are looked at in a thread of their own.
struct Automations {
    /// What to look for; `None`: the service doesn't ask.
    watch: Arc<Mutex<Option<Watch>>>,
    /// The questions open now. One that was answered elsewhere, or whose
    /// time is up, leaves, and its pop-up closes.
    open: Arc<Mutex<BTreeSet<String>>>,
    /// The notifications shown, as long as the service lists them.
    told: BTreeSet<String>,
}

impl Automations {
    fn new(client: &Arc<Client>, screens: Arc<Mutex<Vec<Area>>>) -> Self {
        let watch = Arc::new(Mutex::new(None));
        let (client, looked_for) = (client.clone(), watch.clone());
        thread::spawn(move || watch_programs(&client, &looked_for, &screens));
        Self {
            watch,
            open: Arc::default(),
            told: BTreeSet::new(),
        }
    }

    /// Takes the automations' part out of a new status and acts on it: the
    /// rest is what the menu goes by. Without an answer from the service,
    /// what is open and what was told stay as they were: one slow answer
    /// mustn't ask or tell anything twice.
    fn follow(&mut self, state: &mut ServiceState, client: &Arc<Client>) {
        let ServiceState::Running(status) = state else {
            *lock(&self.watch) = None;
            return;
        };
        *lock(&self.watch) = status.watch.take();
        let asks = std::mem::take(&mut status.asks);
        let tells = std::mem::take(&mut status.tells);
        let now: BTreeSet<String> = asks.iter().map(|a| a.id.clone()).collect();
        let before = std::mem::replace(&mut *lock(&self.open), now);
        for ask in asks.into_iter().filter(|a| !before.contains(&a.id)) {
            let (client, open) = (client.clone(), self.open.clone());
            thread::spawn(move || put_question(&client, &ask, &open));
        }
        for tell in tells.iter().filter(|t| !self.told.contains(&t.id)) {
            say(&tell.title, &tell.text);
        }
        self.told = tells.into_iter().map(|t| t.id).collect();
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows an automation's question, and passes the answer on. Without one, or
/// if it can't be shown, the service goes by the automation's "On time out".
fn put_question(client: &Client, ask: &Ask, open: &Mutex<BTreeSet<String>>) {
    let after = if ask.does_it {
        "It goes ahead in {s} s unless you say no."
    } else {
        "Nothing happens unless you say yes ({s} s)."
    };
    let offer = platform::Offer {
        title: &ask.title,
        text: &ask.text,
        yes: "Yes",
        no: "No",
        after,
        seconds: ask.left_s.max(1),
        dialog: false,
    };
    let yes = match platform::offer(&offer, &|| lock(open).contains(&ask.id)) {
        Ok(Said::Yes) => true,
        Ok(Said::No) => false,
        Ok(Said::Nothing) => return,
        Err(e) => {
            warn!("couldn't ask what an automation asks: {e}");
            return;
        }
    };
    if let Err(why) = client.answer(&ask.id, yes) {
        if yes {
            say(&ask.title, &why);
        }
    }
}

/// Looks at the programs while an automation goes by them, for as long as the
/// tray runs. Without any, the service only hears that this tray could.
fn watch_programs(client: &Client, watch: &Mutex<Option<Watch>>, screens: &Mutex<Vec<Area>>) {
    let mut looker = Looker::default();
    let mut warned = false;
    let mut reports = Reports::default();
    loop {
        thread::sleep(POLL_INTERVAL);
        let Some(watch) = lock(watch).clone() else {
            looker.rest();
            // Tell it afresh once the service asks again.
            reports = Reports::default();
            continue;
        };
        let seen = if watch.is_empty() {
            looker.rest();
            Seen::default()
        } else {
            let screens = lock(screens).clone();
            match looker.look(watch.windows(), &screens) {
                Ok(seen) => seen,
                Err(e) => {
                    if !std::mem::replace(&mut warned, true) {
                        warn!("couldn't look at the programs for the automations: {e}");
                    }
                    continue;
                }
            }
        };
        let report = programs::report(&watch, &seen);
        let now = Instant::now();
        if reports.due(&report, now) {
            match client.report_programs(&report) {
                Ok(()) => reports.sent(report, now),
                Err(e) => debug!("couldn't report the programs: {e}"),
            }
        }
    }
}

/// Waits for the pop-ups of quick switches, until the event loop has gone.
fn wait_for_popups(client: Arc<Client>, proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || {
        let mut last = None;
        loop {
            let Some(answer) = client.next_popup(last) else {
                last = None;
                thread::sleep(POPUP_RETRY);
                continue;
            };
            last = Some(answer.n);
            if let Some(folder) = answer.folder {
                if let Err(e) = platform::open_folder(&folder) {
                    warn!("couldn't open {}: {e}", folder.display());
                }
            }
            // Only a web page: anything else could start a program.
            if let Some(address) = answer.address.filter(|a| a.starts_with("https://")) {
                if let Err(e) = platform::open_url(&address) {
                    warn!("couldn't open {address}: {e}");
                }
            }
            if let Some(popup) = answer.popup {
                if proxy.send_event(UserEvent::Popup(popup)).is_err() {
                    return;
                }
            }
        }
    });
}

/// A window that takes no focus: it opens inactive, and is never clicked.
fn quiet_window(
    size: PhysicalSize<u32>,
    at: PhysicalPosition<i32>,
) -> winit::window::WindowAttributes {
    let window = Window::default_attributes()
        .with_title("Blueteeth")
        .with_inner_size(size)
        .with_position(at)
        .with_decorations(false)
        .with_resizable(false)
        .with_active(false)
        .with_window_level(WindowLevel::AlwaysOnTop);
    #[cfg(target_os = "windows")]
    let window = {
        use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
        window
            .with_skip_taskbar(true)
            .with_corner_preference(CornerPreference::Round)
    };
    #[cfg(target_os = "linux")]
    let window = {
        // Not the window manager's: it can't give it the keyboard.
        use winit::platform::x11::WindowAttributesExtX11;
        window.with_override_redirect(true)
    };
    window
}

/// Set for a tray that is to do without X ([`start_without_x`]).
const NO_X_VAR: &str = "BLUETEETH_TRAY_NO_X";

/// Whether a window can be put above the others here: not by a Wayland
/// program without an X server.
fn can_show_popup() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    !cfg!(target_os = "linux") || (set("DISPLAY") && !set(NO_X_VAR))
}

/// Starts the tray once more, without X: its icon needs none, and an event
/// loop can't be made twice in one program.
#[cfg(target_os = "linux")]
fn start_without_x(claim: Option<platform::TrayClaim>) -> Result<(), Box<dyn Error>> {
    drop(claim); // the next one shows the icon
    std::process::Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1).filter(|a| a != "--open"))
        .env(NO_X_VAR, "1")
        .spawn()?;
    Ok(())
}

impl PopupWindow {
    fn open(event_loop: &ActiveEventLoop, popup: Popup) -> Result<Self, Box<dyn Error>> {
        let (size, at) = Self::spot(event_loop, &popup);
        let window = Rc::new(event_loop.create_window(quiet_window(size, at))?);
        // Clicks go to what is under it.
        window.set_cursor_hittest(false)?;
        let context = Context::new(Rc::clone(&window)).map_err(|e| e.to_string())?;
        let surface = Surface::new(&context, Rc::clone(&window)).map_err(|e| e.to_string())?;
        let mut shown = Self {
            popup,
            window,
            surface,
            until: Instant::now() + POPUP_FOR,
        };
        shown.draw()?;
        Ok(shown)
    }

    /// How large it is and where it goes, on the main screen.
    fn spot(
        event_loop: &ActiveEventLoop,
        popup: &Popup,
    ) -> (PhysicalSize<u32>, PhysicalPosition<i32>) {
        let screen = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next());
        let (at, room, scale) = screen.map_or(((0, 0), (1920, 1080), 1.0), |s| {
            (
                s.position().into(),
                s.size().into(),
                scale_of(s.scale_factor()),
            )
        });
        let (width, height) = popup.size(scale);
        let (x, y) = popup.place(at, room, scale);
        (
            PhysicalSize::new(width, height),
            PhysicalPosition::new(x, y),
        )
    }

    /// Shows `popup` in its place, for as long again.
    fn change(&mut self, event_loop: &ActiveEventLoop, popup: Popup) -> Result<(), Box<dyn Error>> {
        let (size, at) = Self::spot(event_loop, &popup);
        if size != self.window.inner_size() {
            let _ = self.window.request_inner_size(size);
        }
        self.window.set_outer_position(at);
        self.popup = popup;
        self.until = Instant::now() + POPUP_FOR;
        self.draw()
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        let scale = scale_of(self.window.scale_factor());
        self.surface
            .resize(width, height)
            .map_err(|e| e.to_string())?;
        let mut pixels = self.surface.buffer_mut().map_err(|e| e.to_string())?;
        self.popup
            .draw(&mut pixels, (size.width, size.height), scale);
        pixels.present().map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// A screen's scale: 1 to about 5.
#[allow(clippy::cast_possible_truncation)]
fn scale_of(factor: f64) -> f32 {
    factor as f32
}

// =============================================================================
// Event handling
// =============================================================================

impl App {
    fn create_tray(&mut self) -> Result<(), Box<dyn Error>> {
        let entries =
            menu_model::build(&self.state, self.autostart, self.options.demo, self.service);
        let tray = TrayIconBuilder::new()
            .with_icon(make_icon(IconKind::for_state(&self.state))?)
            .with_tooltip(menu_model::summary(&self.state, self.options.demo))
            .with_menu(Box::new(make_menu(&entries)?))
            // The menu on right click only: a left double click opens the
            // window, and each of its clicks would otherwise open the menu.
            .with_menu_on_left_click(false)
            .build()?;
        self.tray = Some(tray);
        start_polling(
            &self.options,
            Arc::clone(&self.client),
            self.proxy.clone(),
            Arc::clone(&self.screens),
        );
        if self.options.demo {
            let _ = self.proxy.send_event(UserEvent::Popup(Popup::demo()));
        } else {
            wait_for_popups(Arc::clone(&self.client), self.proxy.clone());
        }
        Ok(())
    }

    /// Shows the pop-up of a quick switch, in the window that is open if
    /// there is one.
    fn show_popup(&mut self, event_loop: &ActiveEventLoop, popup: Popup) {
        if !can_show_popup() {
            if let Some(words) = popup.in_words() {
                say(&popup.title, &words);
            }
            return;
        }
        let shown = if let Some(open) = &mut self.popup {
            open.change(event_loop, popup)
        } else {
            PopupWindow::open(event_loop, popup).map(|open| self.popup = Some(open))
        };
        if let Err(e) = shown {
            warn!("couldn't show the quick switch pop-up: {e}");
            self.popup = None;
        }
        self.time_popup(event_loop);
    }

    /// Closes the pop-up once its time is up, and wakes for that.
    fn time_popup(&mut self, event_loop: &ActiveEventLoop) {
        if self
            .popup
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.until)
        {
            self.popup = None;
        }
        event_loop.set_control_flow(
            self.popup
                .as_ref()
                .map_or(ControlFlow::Wait, |p| ControlFlow::WaitUntil(p.until)),
        );
    }

    /// Redraws icon, tooltip and menu from the current state.
    fn refresh(&mut self) -> Result<(), Box<dyn Error>> {
        let entries =
            menu_model::build(&self.state, self.autostart, self.options.demo, self.service);
        let menu = make_menu(&entries)?;
        if let Some(tray) = &self.tray {
            tray.set_menu(Some(Box::new(menu)));
        }
        self.show_icon();
        Ok(())
    }

    /// Redraws icon and tooltip. Windows refuses while there is no taskbar,
    /// and the icon that comes with the new one is the last that it took.
    fn show_icon(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let change = || -> Result<(), Box<dyn Error>> {
            tray.set_icon(Some(make_icon(IconKind::for_state(&self.state))?))?;
            tray.set_tooltip(Some(menu_model::summary(&self.state, self.options.demo)))?;
            Ok(())
        };
        let changed = change();
        if let Err(e) = &changed {
            if !self.icon_due {
                warn!("couldn't change the tray icon, trying again: {e}");
            }
        }
        self.icon_due = changed.is_err();
    }

    /// Brings the open window to the front, or to `route`; one that was in
    /// front already goes to its home page. With none, opens one where "Window
    /// opens in" says.
    fn open_page(&self, route: Option<&str>) {
        match self.state {
            ServiceState::Running(_) => {}
            // A double click: the greyed-out menu items can't be chosen.
            ServiceState::Unreachable => return say_not_running(self.service),
            ServiceState::Checking => {
                return say("Blueteeth is still starting", "Try again in a moment.");
            }
        }
        let open = self.reuse_window.then(platform::show_open_window);
        if let Some(in_front) = open.flatten() {
            // Only brought forward, it stays on the page it's on.
            if in_front || route.is_some() {
                let (client, route) = (Arc::clone(&self.client), route.map(str::to_owned));
                thread::spawn(move || client.send_window(route.as_deref()));
            }
            return;
        }
        let Some(url) = self.client.page(route) else {
            warn!("no window token yet; can't open the page");
            say_no_token();
            return;
        };
        // The address holds the token, so it is never logged.
        let opened = match self.window {
            WindowMode::App => platform::open_app_window(&url),
            WindowMode::Browser => platform::open_url(&url),
        };
        if let Err(e) = opened {
            error!("couldn't open the Blueteeth window: {e}");
            say_not_opened();
        }
    }

    /// Whether the service lets this account only see and move devices.
    fn limited(&self) -> bool {
        matches!(&self.state, ServiceState::Running(status) if status.limited)
    }

    /// Takes in the window's settings, read with a status poll.
    fn follow_settings(&mut self, settings: TraySettings) {
        self.window = settings.window;
        self.reuse_window = settings.reuse_window;
        self.follow_window_autostart(settings.autostart);
        if !self.start_handled {
            self.start_handled = true;
            self.open_on_start(settings.open_on_start);
        }
    }

    /// "Open the window when it starts", once per tray start. The tray's
    /// first start ever is noted whatever the setting, so "first run only"
    /// means just that.
    fn open_on_start(&self, setting: OpenOnStart) {
        if settings::should_open_on_start(setting, settings::started_before()) {
            info!("opening the window as the tray starts ({setting:?})");
            self.open_page(None);
        }
        note_first_start();
    }

    /// Applies the window's "Start with Windows" choice when it differs from
    /// what Windows has, unless the tray itself just changed it.
    fn follow_window_autostart(&mut self, wanted: bool) {
        // That choice is the administrators'; this account keeps its own.
        if self.limited() {
            return;
        }
        if !self.synced {
            self.synced = true;
            if wanted != self.autostart {
                self.send_autostart_setting();
            }
            return;
        }
        if self.refused.blocks(wanted)
            || self.tray_change_until.is_some_and(|t| Instant::now() < t)
            || wanted == self.autostart
        {
            return;
        }
        match platform::set_autostart(wanted) {
            Ok(()) => info!(
                "start with Windows: {} (chosen in the window)",
                if wanted { "on" } else { "off" }
            ),
            Err(e) => {
                error!("couldn't change starting with Windows: {e}");
                self.refused = Refused(Some(wanted));
                say_autostart_unchanged();
            }
        }
        self.autostart = platform::autostart_enabled();
        if let Err(e) = self.refresh() {
            error!("couldn't update the tray icon: {e}");
        }
    }

    /// Tells the window what Windows has, off this thread (the request can
    /// wait up to a second); meanwhile the window's old choice is ignored.
    fn send_autostart_setting(&mut self) {
        if self.limited() {
            return;
        }
        self.tray_change_until = Some(Instant::now() + TRAY_CHANGE_GRACE);
        let client = Arc::clone(&self.client);
        let on = self.autostart;
        thread::spawn(move || {
            if !client.set_autostart_setting(on) {
                debug!("the window's Start with Windows setting wasn't updated");
            }
        });
    }

    fn on_action(&mut self, event_loop: &ActiveEventLoop, action: Action) {
        match action {
            Action::Open => self.open_page(None),
            Action::AddDevice => self.open_page(Some(ADD_DEVICE_ROUTE)),
            Action::Steal(address) => {
                let ServiceState::Running(status) = &self.state else {
                    return;
                };
                let Some(question) = menu_model::steal_question(status, &address) else {
                    return;
                };
                if self.asking.swap(true, Ordering::AcqRel) {
                    return; // one question at a time
                }
                let (client, asking) = (Arc::clone(&self.client), Arc::clone(&self.asking));
                // Off this thread: the answer can take any time, and the
                // request a few seconds.
                thread::spawn(move || {
                    let answer = platform::ask("Steal device", &question);
                    asking.store(false, Ordering::Release);
                    match answer {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(e) => {
                            error!("couldn't ask before stealing a device: {e}");
                            return;
                        }
                    }
                    match client.steal(&address) {
                        Ok(stolen) => {
                            info!("steal device {address}: plays here now");
                            offer_back(&client, &address, &stolen);
                        }
                        Err(why) => say("The device wasn't stolen", &why),
                    }
                });
            }
            Action::Quick(id) => {
                let client = Arc::clone(&self.client);
                thread::spawn(move || match client.run_quick(&id) {
                    Ok(to) => info!("quick switch {id}: to {to}"),
                    Err(why) => say("The devices weren't moved", &why),
                });
            }
            Action::TogglePlaying => {
                // The click moved the tick by itself: back to what is set,
                // until the service says it changed.
                if let Err(e) = self.refresh() {
                    error!("couldn't update the tray icon: {e}");
                }
                let ServiceState::Running(status) = &self.state else {
                    return;
                };
                let Some(playing) = status.playing.clone() else {
                    return;
                };
                let (client, proxy) = (Arc::clone(&self.client), self.proxy.clone());
                thread::spawn(move || {
                    let what = if playing.disabled { "on" } else { "off" };
                    match client.set_plays(&playing.server, playing.disabled) {
                        Ok(moved) => {
                            info!("playing on this PC: {what}");
                            // A missed answer waits for the next poll.
                            let now = client.fetch();
                            if matches!(now, ServiceState::Running(_)) {
                                let _ = proxy.send_event(UserEvent::State(now));
                            }
                            if playing.disabled && !moved.is_empty() {
                                offer_return(&client, &playing.server, &moved);
                            }
                        }
                        Err(why) => {
                            warn!("couldn't turn playing on this PC {what}: {why}");
                            say(&format!("Playing on this PC wasn't turned {what}"), &why);
                        }
                    }
                });
            }
            Action::ToggleAutostart => {
                let wanted = !self.autostart;
                match platform::set_autostart(wanted) {
                    Ok(()) => info!("start with Windows: {}", if wanted { "on" } else { "off" }),
                    Err(e) => {
                        error!("couldn't change starting with Windows: {e}");
                        say_autostart_unchanged();
                    }
                }
                self.refused = Refused::default();
                // Show what is actually set, whether or not the change worked.
                self.autostart = platform::autostart_enabled();
                self.send_autostart_setting();
                if let Err(e) = self.refresh() {
                    error!("couldn't update the tray icon: {e}");
                }
            }
            Action::StartService | Action::StopService | Action::RestartService => {
                let (op, doing, verb) = match action {
                    Action::StartService => (platform::ServiceOp::Start, "starting", "start"),
                    Action::StopService => (platform::ServiceOp::Stop, "stopping", "stop"),
                    _ => (platform::ServiceOp::Restart, "restarting", "restart"),
                };
                info!("{doing} the Blueteeth service");
                thread::spawn(move || match platform::control_service(op) {
                    Ok(()) => info!("{doing} the Blueteeth service: done"),
                    Err(e) => {
                        error!("{doing} the Blueteeth service failed: {e}");
                        say(
                            &format!("The Blueteeth service didn't {verb}"),
                            "Try again from the Service menu. If it still fails, restart this PC.",
                        );
                    }
                });
            }
            Action::Quit => {
                self.tray = None; // removes the icon now, not at process exit
                event_loop.exit();
            }
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        // The icon must be made once the event loop is running.
        if cause == StartCause::Init {
            if let Err(e) = self.create_tray() {
                error!("couldn't create the tray icon: {e}");
                event_loop.exit();
            }
        }
        if self.popup.is_some() {
            self.time_popup(event_loop);
        }
    }

    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        // The pop-up is the only window there is.
        let redraw = matches!(
            event,
            WindowEvent::RedrawRequested | WindowEvent::Resized(_)
        );
        if let Some(open) = self.popup.as_mut().filter(|_| redraw) {
            if let Err(e) = open.draw() {
                warn!("couldn't draw the quick switch pop-up: {e}");
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            // Right click shows the menu (tray-icon does that itself).
            UserEvent::Tray(TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }) => self.open_page(None),
            // Linux trays (StatusNotifierItem) say "activate" for a left
            // click and have no double click.
            #[cfg(target_os = "linux")]
            UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            }) => self.open_page(None),
            UserEvent::Tray(_) => {}
            UserEvent::Menu(event) => match Action::from_id(&event.id.0) {
                Some(action) => self.on_action(event_loop, action),
                None => warn!("unknown menu item {:?}", event.id.0),
            },
            UserEvent::Settings(settings) => self.follow_settings(settings),
            UserEvent::Popup(popup) => self.show_popup(event_loop, popup),
            UserEvent::Renewed => {
                info!("Blueteeth was upgraded; going on as the new version");
                self.renewed = true;
                event_loop.exit();
            }
            UserEvent::State(state) => {
                let screens = event_loop.available_monitors().map(|m| {
                    let whole = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
                    Area {
                        x: m.position().x,
                        y: m.position().y,
                        w: whole(m.size().width),
                        h: whole(m.size().height),
                    }
                });
                *lock(&self.screens) = screens.collect();
                if state != self.state {
                    self.state = state;
                    if let Err(e) = self.refresh() {
                        error!("couldn't update the tray icon: {e}");
                    }
                } else if self.icon_due {
                    self.show_icon();
                }
            }
        }
    }
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    let options = parse_options()?;
    // First, so `--open` doesn't wait for the clean-up below: until the old
    // data folder has moved, the token is still found in it.
    let opened = options.open.then(|| open_window(options.port));
    // Folders and the sign-in entry from before the rename to Blueteeth.
    blueteeth_tray::rename::run();
    let claim = platform::claim_tray(options.open);
    if claim.is_none() && !options.demo {
        return opened.unwrap_or(Ok(()));
    }
    // The window is open already: "Open the window when it starts" has
    // nothing to add.
    let window_opened = matches!(opened, Some(Ok(())));
    // Nor does a tray that takes over from the one before an upgrade.
    let start_handled = window_opened || std::env::var_os(RENEWED_VAR).is_some();
    if window_opened {
        note_first_start();
    }
    if let Some(Err(e)) = opened {
        error!("couldn't open the Blueteeth window: {e}");
    }

    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "linux")]
    if can_show_popup() {
        // Through X, also in a Wayland session: only there can the pop-up of
        // a quick switch be put above a game.
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11();
    }
    let event_loop = match builder.build() {
        Ok(event_loop) => event_loop,
        #[cfg(target_os = "linux")]
        Err(e) if can_show_popup() => {
            warn!("no pop-ups: can't use X ({e})");
            return start_without_x(claim);
        }
        Err(e) => return Err(e.into()),
    };
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let _ = tray_proxy.send_event(UserEvent::Tray(event));
    }));
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event));
    })));

    let service = !options.demo && platform::service_installed();
    let mut app = App {
        client: Arc::new(Client::new(options.port)),
        options,
        proxy,
        tray: None,
        state: ServiceState::Checking,
        autostart: platform::autostart_enabled(),
        tray_change_until: None,
        refused: Refused::default(),
        synced: false,
        window: WindowMode::default(),
        reuse_window: true,
        start_handled,
        service,
        renewed: false,
        icon_due: false,
        asking: Arc::new(AtomicBool::new(false)),
        popup: None,
        screens: Arc::default(),
    };
    let exe = std::env::current_exe();
    let ran = event_loop.run_app(&mut app);
    platform::end_offers();
    ran?;
    if app.renewed {
        let port = app.options.port;
        // This icon goes first, and on Linux the name only one tray has.
        drop(app);
        platform::give_up(claim);
        let mut args = Vec::new();
        if port != DEFAULT_PORT {
            args = vec!["--port".to_owned(), port.to_string()];
        }
        platform::start_renewed_tray(&exe?, &args)?;
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_second_miss_in_a_row_is_shown() {
        let mut misses = Misses::default();
        assert!(misses.passes(true));
        assert!(!misses.passes(false));
        assert!(misses.passes(true), "back: the count starts again");
        assert!(!misses.passes(false));
        assert!(misses.passes(false));
        assert!(misses.passes(false));
    }

    #[test]
    fn a_refused_choice_waits_until_it_changes() {
        let mut refused = Refused(Some(true));
        assert!(refused.blocks(true) && refused.blocks(true));
        assert!(!refused.blocks(false));
        assert!(!refused.blocks(true), "chosen anew");
    }

    #[test]
    fn a_poll_that_fails_forgets_nothing_open_or_told() {
        let known: BTreeSet<String> = ["0000000a".to_owned()].into();
        let mut automations = Automations {
            watch: Arc::new(Mutex::new(Some(Watch::default()))),
            open: Arc::new(Mutex::new(known.clone())),
            told: known.clone(),
        };
        let client = Arc::new(Client::new(DEFAULT_PORT));
        automations.follow(&mut ServiceState::Unreachable, &client);
        assert_eq!(*lock(&automations.open), known);
        assert_eq!(automations.told, known);
        assert_eq!(*lock(&automations.watch), None, "nothing to look for");
        // Answered elsewhere, and no longer listed.
        automations.follow(&mut ServiceState::Running(Status::default()), &client);
        assert!(lock(&automations.open).is_empty() && automations.told.is_empty());
    }
}
