//! Roamba tray icon. See the library docs (`lib.rs`) and `README.md`.
//!
//! Usage: `roamba-tray [--demo] [--port N]`. `--demo` shows made-up status
//! (labelled as such) instead of asking the service. Set `RUST_LOG=debug`
//! for more detail.

#![forbid(unsafe_code)]
// No console window when started at sign-in; logs then go nowhere, as with
// any Windows tray program. Debug builds keep the console for development.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// =============================================================================
// Imports
// =============================================================================

use std::error::Error;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, error, info, warn};
use roamba_tray::client::Client;
use roamba_tray::icon::{self, ICON_SIZE, IconKind};
use roamba_tray::menu_model::{self, Action, Entry};
use roamba_tray::platform;
use roamba_tray::status::{DEFAULT_PORT, ServiceState, Status};
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

// =============================================================================
// Constants
// =============================================================================

const USAGE: &str = "usage: roamba-tray [--demo] [--port N]";

/// How often the service is asked for its status.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How long a change made from the tray menu outranks the window's old
/// choice while it reaches the service (a few polls).
const TRAY_CHANGE_GRACE: Duration = Duration::from_secs(6);

/// The web page's route for the pairing screen (after the `#`).
const ADD_DEVICE_ROUTE: &str = "/add";

// =============================================================================
// Types
// =============================================================================

struct Options {
    demo: bool,
    port: u16,
}

/// Everything that wakes the event loop.
enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    State(ServiceState),
    /// The window's "Start with Windows" choice, read with the status.
    AutostartWanted(bool),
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
    /// Whether the window's setting has been brought in line with what
    /// Windows has. Until then Windows wins: the setting's default (on)
    /// must not quietly add the tray to startup.
    synced: bool,
}

// =============================================================================
// Helpers
// =============================================================================

fn parse_options() -> Result<Options, String> {
    let mut options = Options {
        demo: false,
        port: DEFAULT_PORT,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => options.demo = true,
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
        } => Box::new(CheckMenuItem::with_id(
            action.id(),
            label,
            true,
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

/// Asks the service for its status every `POLL_INTERVAL`, until the event
/// loop has gone. In demo mode, sends the demo status once instead.
fn start_polling(options: &Options, client: Arc<Client>, proxy: EventLoopProxy<UserEvent>) {
    if options.demo {
        let _ = proxy.send_event(UserEvent::State(ServiceState::Running(Status::demo())));
        return;
    }
    thread::spawn(move || {
        loop {
            let state = client.fetch();
            let running = matches!(state, ServiceState::Running(_));
            if proxy.send_event(UserEvent::State(state)).is_err() {
                return; // the event loop has ended
            }
            if running {
                if let Some(wanted) = client.autostart_setting() {
                    if proxy
                        .send_event(UserEvent::AutostartWanted(wanted))
                        .is_err()
                    {
                        return;
                    }
                }
            }
            thread::sleep(POLL_INTERVAL);
        }
    });
}

// =============================================================================
// Event handling
// =============================================================================

impl App {
    fn create_tray(&mut self) -> Result<(), Box<dyn Error>> {
        let entries = menu_model::build(&self.state, self.autostart, self.options.demo);
        let tray = TrayIconBuilder::new()
            .with_icon(make_icon(IconKind::for_state(&self.state))?)
            .with_tooltip(menu_model::summary(&self.state, self.options.demo))
            .with_menu(Box::new(make_menu(&entries)?))
            // The menu on right click only: a left double click opens the
            // window, and each of its clicks would otherwise open the menu.
            .with_menu_on_left_click(false)
            .build()?;
        self.tray = Some(tray);
        start_polling(&self.options, Arc::clone(&self.client), self.proxy.clone());
        Ok(())
    }

    /// Redraws icon, tooltip and menu from the current state.
    fn refresh(&self) -> Result<(), Box<dyn Error>> {
        let Some(tray) = &self.tray else {
            return Ok(());
        };
        let entries = menu_model::build(&self.state, self.autostart, self.options.demo);
        tray.set_icon(Some(make_icon(IconKind::for_state(&self.state))?))?;
        tray.set_tooltip(Some(menu_model::summary(&self.state, self.options.demo)))?;
        tray.set_menu(Some(Box::new(make_menu(&entries)?)));
        Ok(())
    }

    /// Opens the page (at `route`, if any) in an app window.
    fn open_page(&self, route: Option<&str>) {
        if !matches!(self.state, ServiceState::Running(_)) {
            return; // nothing to open; the menu already says why
        }
        let Some(url) = self.client.page(route) else {
            warn!("no window token yet; can't open the page");
            return;
        };
        // The address holds the token, so it is never logged.
        if let Err(e) = platform::open_app_window(&url) {
            error!("couldn't open the Roamba window: {e}");
        }
    }

    /// Applies the window's "Start with Windows" choice when it differs from
    /// what Windows has, unless the tray itself just changed it.
    fn follow_window_autostart(&mut self, wanted: bool) {
        if !self.synced {
            self.synced = true;
            if wanted != self.autostart {
                self.send_autostart_setting();
            }
            return;
        }
        if self.tray_change_until.is_some_and(|t| Instant::now() < t) || wanted == self.autostart {
            return;
        }
        match platform::set_autostart(wanted) {
            Ok(()) => info!(
                "start with Windows: {} (chosen in the window)",
                if wanted { "on" } else { "off" }
            ),
            Err(e) => error!("couldn't change starting with Windows: {e}"),
        }
        self.autostart = platform::autostart_enabled();
        if let Err(e) = self.refresh() {
            error!("couldn't update the tray icon: {e}");
        }
    }

    /// Tells the window what Windows has, off this thread (the request can
    /// wait up to a second); meanwhile the window's old choice is ignored.
    fn send_autostart_setting(&mut self) {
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
            Action::ToggleAutostart => {
                let wanted = !self.autostart;
                match platform::set_autostart(wanted) {
                    Ok(()) => info!("start with Windows: {}", if wanted { "on" } else { "off" }),
                    Err(e) => error!("couldn't change starting with Windows: {e}"),
                }
                // Show what is actually set, whether or not the change worked.
                self.autostart = platform::autostart_enabled();
                self.send_autostart_setting();
                if let Err(e) = self.refresh() {
                    error!("couldn't update the tray icon: {e}");
                }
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
    }

    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            // Right click shows the menu (tray-icon does that itself).
            UserEvent::Tray(TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }) => self.open_page(None),
            UserEvent::Tray(_) => {}
            UserEvent::Menu(event) => match Action::from_id(&event.id.0) {
                Some(action) => self.on_action(event_loop, action),
                None => warn!("unknown menu item {:?}", event.id.0),
            },
            UserEvent::AutostartWanted(wanted) => self.follow_window_autostart(wanted),
            UserEvent::State(state) => {
                if state != self.state {
                    self.state = state;
                    if let Err(e) = self.refresh() {
                        error!("couldn't update the tray icon: {e}");
                    }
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

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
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

    let mut app = App {
        client: Arc::new(Client::new(options.port)),
        options,
        proxy,
        tray: None,
        state: ServiceState::Checking,
        autostart: platform::autostart_enabled(),
        tray_change_until: None,
        synced: false,
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}
