//! Which request is which: every path of the API, and what's read from it.

use blueteeth_core::hex::parse_address;

use super::answers::Reply;
use crate::web::{assets, boards, guests, quick};

/// Asked of another server of the cluster, never by a window: is this the
/// sign-in code you show?
pub(super) const CODE_CHECK: &str = "/api/v1/lan/code-check";

/// Whether a request may have changed what the state shows, so that the
/// state kept for up to a second must be built again. Not a `GET`, not one
/// that was refused, and not the two that only report or ask and come
/// several times a second or every 2 s for as long as a tray runs: the
/// tray's list of programs and a window listening for a device's buttons.
/// Each rebuild holds the lock input reports need.
pub(super) fn changes_state(method: &str, path: &str, reply: &Reply) -> bool {
    if method == "GET" {
        return false;
    }
    if matches!(reply, Reply::Answer(answer) if answer.status >= 400) {
        return false;
    }
    !(path == "/api/v1/programs"
        || (path.starts_with("/api/v1/devices/") && path.ends_with("/buttons")))
}

/// Where a request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// One of the page's files.
    Asset(&'static assets::Asset),
    /// `GET /api/v1/status`.
    Status,
    /// `GET /api/v1/state`.
    State,
    /// `PATCH /api/v1/devices/<address>`, with the address in capitals.
    PatchDevice(String),
    /// `GET /api/v1/settings`.
    GetSettings,
    /// `PATCH /api/v1/settings`.
    PatchSettings,
    /// `GET /api/v1/log?after=<seq>`.
    Log(u64),
    /// `GET /api/v1/logs`: the daily log files, by date.
    LogDays,
    /// `GET /api/v1/logs/<date>?from=<byte>`: part of one.
    LogDay(String, u64),
    /// `GET /api/v1/logs/nodes`: the software nodes' own logs on this PC.
    NodeLogs,
    /// `GET /api/v1/logs/nodes/<adapter key>?from=<byte>&old=1`: part of
    /// one, or of the one set aside before it.
    NodeLog(String, bool, u64),
    /// `GET /api/v1/events`.
    Events,
    /// `GET /api/v1/signal?device=<address>`: a device's signal over the
    /// last ten minutes, with the address in capitals (`None` if missing or
    /// not an address).
    Signal(Option<String>),
    /// `POST /api/v1/nodes/<serial>/wifi`: join a Wi-Fi network.
    SetNodeWifi(String),
    /// `DELETE /api/v1/nodes/<serial>/wifi`: forget it.
    ForgetNodeWifi(String),
    /// `POST /api/v1/nodes/<serial>/wifi/scan`: look for Wi-Fi networks.
    ScanNodeWifi(String),
    /// `POST /api/v1/nodes/<serial>/wifi/change`: one node of a change.
    ChangeNodeWifi(String),
    /// `PATCH /api/v1/nodes/<serial>/look`: its icon and colour. In the
    /// shared settings, so never passed on.
    NodeLook(String),
    /// `POST /api/v1/wifi/change`: several nodes at once.
    ChangeWifi,
    /// `GET /api/v1/rebalance`: what that would do.
    PreviewRebalance,
    /// `POST /api/v1/rebalance`: look now for nodes to move.
    Rebalance,
    /// `POST /api/v1/wifi/saved`.
    SaveWifi,
    /// `DELETE /api/v1/wifi/saved`.
    ForgetSavedWifi,
    /// `POST /api/v1/nodes/<serial>/wifi/phone`: the name and password of the
    /// network it opens to be set up from a phone. Not a `GET`, which every
    /// role may send: only an administrator may see it.
    NodeSetupNetwork(String),
    /// `POST /api/v1/nodes/<serial>/update`: install the service's firmware.
    UpdateNode(String),
    /// `POST /api/v1/nodes/<serial>/borrow`: take it from the server that
    /// holds it, update it here and give it back.
    BorrowNode(String),
    /// `POST /api/v1/nodes/<serial>/bluetooth`: turn its Bluetooth on or off.
    SetNodeBluetooth(String),
    /// `POST /api/v1/boards/<drive>/flash`: install Blueteeth on a board in
    /// boot mode (the drive ID in capitals).
    FlashBoard(String),
    /// `POST /api/v1/serial/flash`: install Blueteeth on an ESP32 board on a
    /// USB-serial port (`{"port", "board"}`).
    FlashSerial,
    /// `POST /api/v1/devices/<address>/forget`: unpair it everywhere.
    ForgetDevice(String),
    /// `DELETE /api/v1/forgotten/<address>`: drop the settings kept for a
    /// forgotten device.
    DropForgotten(String),
    /// `POST /api/v1/upgrade`: look for a new version of Blueteeth, and
    /// upgrade this server to it. The body is ignored.
    Upgrade,
    /// `POST /api/v1/upgrade/all`: every server of the cluster.
    UpgradeAll,
    /// `GET /api/v1/adapters`: this PC's own Bluetooth adapters (the
    /// software node), only on this PC.
    Adapters,
    /// `POST /api/v1/adapters/<key>/use`: run one as a software node.
    UseAdapter(String),
    /// `POST /api/v1/adapters/<key>/remove` (`{"give_back": bool}`): stop
    /// using it as a node, and maybe give it back to Windows.
    RemoveAdapter(String),
    /// `POST /api/v1/adapters/<key>/start`, `/stop`, `/restart`: its node's
    /// program, kept set up.
    AdapterAction(String, &'static str),
    /// `POST /api/v1/devices/<address>/reconnect`: unplug its virtual USB
    /// device and plug a fresh one in; Bluetooth stays connected.
    ReconnectDevice(String),
    /// `POST /api/v1/devices/<address>/buttons`: listen to it for a quick
    /// switch's buttons ([`crate::web::quick`]).
    DeviceButtons(String),
    /// `POST /api/v1/rooms` ([`crate::web::places`]).
    AddRoom,
    /// `POST /api/v1/automations` ([`crate::web::automations`]).
    AddAutomation,
    /// `PATCH /api/v1/automations/<id>`.
    PatchAutomation(String),
    /// `DELETE /api/v1/automations/<id>`.
    RemoveAutomation(String),
    /// `POST /api/v1/automations/try`.
    TryAutomation,
    /// `POST /api/v1/automations/asks/<id>`.
    AnswerAutomation(String),
    /// `POST /api/v1/programs`, from this PC's tray.
    ReportPrograms,
    /// `GET /api/v1/popup[?after=<n>]` ([`crate::web::popup`]).
    Popup(Option<u64>),
    /// `POST /api/v1/programs/<PC>`.
    ListPrograms(String),
    /// `POST /api/v1/coverage` ([`crate::web::coverage`]).
    AddSpot,
    /// `DELETE /api/v1/coverage/<id>`, or all of them.
    RemoveSpot(Option<String>),
    /// `POST /api/v1/button-profiles` ([`crate::web::buttons`]).
    AddButtons,
    /// `PATCH /api/v1/button-profiles/<id>`.
    PatchButtons(String),
    /// `DELETE /api/v1/button-profiles/<id>`.
    RemoveButtons(String),
    /// `GET /api/v1/inputs[?computer=<id>]`: how often each device that plays
    /// on that computer, else this one, had input ([`crate::web::model::Model::inputs`]).
    /// The map asks a few times a second while it moves with real input.
    Inputs(Option<String>),
    /// `POST /api/v1/floor-plan` ([`crate::web::floor_plan`]).
    SetFloorPlan,
    /// `PATCH /api/v1/coverage/<id>`.
    PlaceSpot(String),
    /// `POST /api/v1/console-names` ([`crate::web::console_names`]).
    AddConsoleName,
    /// `PATCH /api/v1/console-names/<id>`.
    PatchConsoleName(String),
    /// `DELETE /api/v1/console-names/<id>`.
    RemoveConsoleName(String),
    /// `POST /api/v1/console-presets` ([`crate::web::console_presets`]).
    AddConsolePreset,
    /// `PATCH /api/v1/console-presets/<id>`.
    PatchConsolePreset(String),
    /// `POST /api/v1/console-presets/<id>/reset`.
    ResetConsolePreset(String),
    /// `DELETE /api/v1/console-presets/<id>`.
    RemoveConsolePreset(String),
    /// `POST /api/v1/rooms/order`.
    OrderRooms,
    /// `POST /api/v1/nodes/<serial>/solo`.
    SoloNode(String),
    /// `POST /api/v1/rooms/place`.
    PlaceInRoom,
    /// `PATCH /api/v1/rooms/<id>`.
    PatchRoom(String),
    /// `DELETE /api/v1/rooms/<id>`.
    RemoveRoom(String),
    /// `POST /api/v1/sent-keys` ([`crate::web::sent_keys`]).
    AddSentKeys,
    /// `PATCH /api/v1/sent-keys/<id>`.
    PatchSentKeys(String),
    /// `DELETE /api/v1/sent-keys/<id>`.
    RemoveSentKeys(String),
    /// `POST /api/v1/sent-keys/<id>/run`.
    RunSentKeys(String),
    /// `POST /api/v1/quick-switches`.
    AddQuickSwitch,
    /// `PATCH /api/v1/quick-switches/<id>`.
    PatchQuickSwitch(String),
    /// `DELETE /api/v1/quick-switches/<id>`.
    RemoveQuickSwitch(String),
    /// `POST /api/v1/quick-switches/<id>/run`.
    RunQuickSwitch(String),
    /// `POST /api/v1/devices/<address>/play-here`: "Steal device", from the
    /// computer it plays on to this one ([`crate::web::plays`]).
    PlayHere(String),
    /// `POST /api/v1/nodes/<serial>/tv` ([`crate::web::tvs`]).
    NodeTv(String),
    /// `POST /api/v1/nodes/<serial>/pad` ([`crate::web::pads`]).
    NodePad(String),
    /// `POST /api/v1/tvs/search`: the TV boxes on the home network.
    FindTvs,
    /// `POST /api/v1/tvs/pair`: pairs with one over it.
    PairTv,
    /// `PATCH /api/v1/tvs/<id>`.
    PatchTv(String),
    /// `DELETE /api/v1/tvs/<id>`.
    RemoveTv(String),
    /// `POST /api/v1/switch2-wake` `{"node"}`: wakes the Switch 2 that node
    /// is plugged into ([`crate::web::console_wake`]).
    WakeSwitch2,
    /// `GET /api/v1/capture?after=<number>&log=<number>` ([`crate::web::capture`]).
    Capture(u64, u64),
    /// `POST /api/v1/capture` `{"seconds"}`: starts one, or stops it (0).
    StartCapture,
    /// `GET /api/v1/radio?node=<serial>&after=<number>`: what a node's
    /// radio heard and carried, each second after that one; keeps it reporting.
    Radio(String, u64),
    /// `POST /api/v1/devices/<address>/borrow`: that, for as long as the
    /// Test page says it's open.
    Borrow(String),
    /// `POST /api/v1/devices/<address>/borrow/keep`: it is.
    KeepLoan(String),
    /// `POST /api/v1/devices/<address>/give-back`: undoes that.
    GiveBack(String),
    /// `POST /api/v1/devices/<address>/node` `{"node"}`: connect it through
    /// that node (`crate::web::through`).
    ConnectThrough(String),
    /// `POST /api/v1/devices/<address>/reconnect-bluetooth`: have its node
    /// drop the Bluetooth link so it connects again.
    ReconnectBluetooth(String),
    /// `POST /api/v1/devices/<address>/disconnect-bluetooth`: have its node
    /// drop the Bluetooth link, leaving it asleep.
    DisconnectBluetooth(String),
    /// `POST /api/v1/devices/<address>/identify`: rumble it briefly and
    /// flash its lights ([`crate::web::devtools`]).
    IdentifyDevice(String),
    /// `GET /api/v1/devices/<address>/diagnose`: its live facts.
    DiagnoseDevice(String),
    /// `GET …/diagnose/keys`: the same with the keys held, asked by another
    /// server for an admin. A path of its own, which servers before 0.9.0
    /// never pass on: a query they would, from anybody.
    DiagnoseKeys(String),
    /// `POST /api/v1/scan`: look for devices to pair.
    StartScan,
    /// `DELETE /api/v1/scan`: stop looking.
    StopScan,
    /// Drops what the search found.
    ClearScan,
    /// `POST /api/v1/pair`: pair a device the scan found.
    Pair,
    /// `DELETE /api/v1/pair`: clear a finished pairing, or reject a prompt.
    DismissPair,
    /// `POST /api/v1/pair/input`: answer a passkey prompt.
    PairInput,
    /// `POST /api/v1/nodes/<serial>/settings`: room name, signal
    /// correction and the node's own settings.
    NodeSettings(String),
    /// `POST /api/v1/nodes/<serial>/identify`: blink its light.
    IdentifyNode(String),
    /// `POST /api/v1/nodes/<serial>/restart`.
    RestartNode(String),
    /// `POST /api/v1/nodes/<serial>/identity`: give it the shared identity.
    NodeIdentity(String),
    /// `POST /api/v1/nodes/<serial>/forget`: remove the node from the whole
    /// cluster ([`crate::web::node_removal`]).
    ForgetNode(String),
    /// A known path with the wrong method.
    WrongMethod,
    /// Nothing here.
    NotFound,
}

/// What a request that may be passed on to another server is about.
pub(super) enum About<'a> {
    /// A node, by serial.
    Node(&'a str),
    /// A device's Bluetooth link: its node's holder runs it, and
    /// [`Shared::drop_bluetooth`] asks there, for each half of a pair.
    Link,
    /// A device, by address: the server it plays on runs it.
    Played(&'a str),
}

/// The node or device `route` acts on, if it's one a window passes on to
/// the server holding the node (clusters); `None` for everything else.
pub(super) fn passed_on_about(route: &Route) -> Option<About<'_>> {
    match route {
        Route::SetNodeWifi(s)
        | Route::ForgetNodeWifi(s)
        | Route::ScanNodeWifi(s)
        | Route::ChangeNodeWifi(s)
        | Route::NodeSetupNetwork(s)
        | Route::UpdateNode(s)
        | Route::SetNodeBluetooth(s)
        | Route::NodeSettings(s)
        | Route::IdentifyNode(s)
        | Route::RestartNode(s)
        | Route::NodeTv(s)
        | Route::NodePad(s)
        | Route::NodeIdentity(s)
        | Route::ForgetNode(s)
        | Route::Radio(s, _) => Some(About::Node(s)),
        Route::ReconnectBluetooth(_) | Route::DisconnectBluetooth(_) => Some(About::Link),
        Route::ReconnectDevice(a) | Route::IdentifyDevice(a) => Some(About::Played(a)),
        _ => None,
    }
}

/// What a guest's phone asks, without being signed in.
pub(super) fn is_guests(path: &str) -> bool {
    matches!(
        path,
        guests::INPUT | guests::JOIN | guests::PLACE | guests::LEAVE
    )
}

/// `/api/v1/automations/asks/<id>`.
pub(super) fn is_answer(path: &str) -> bool {
    path.strip_prefix("/api/v1/automations/asks/")
        .is_some_and(quick::valid_id)
}

/// `/api/v1/devices/<address>/identify`.
pub(super) fn is_identify_device(path: &str) -> bool {
    path.strip_prefix("/api/v1/devices/")
        .and_then(|rest| rest.strip_suffix("/identify"))
        .is_some_and(|address| parse_address(address).is_some())
}

/// The tray sends the open window to a page: `{"route"}`
/// ([`Shared::send_window`]).
pub(super) const GO: &str = "/api/v1/go";

/// The page without the token asks here for it (its Refresh on "Open
/// Blueteeth from the tray icon", owner, 2026-12-17): only by `POST`, with
/// an `Origin` that is this window's own (a browser always sends it on a
/// `POST`), and `Host` checked as always; never over the network. The
/// token file is readable by every user of this PC, so this gives a local
/// program nothing new; a web page elsewhere can't ask. Never the
/// administrators' token.
pub(super) const TOKEN_FOR_PAGE: &str = "/api/v1/reopen";

/// Where `method` and `url` go.
#[must_use]
pub fn route(method: &str, url: &str) -> Route {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let only = |wanted: &str, route: Route| {
        if method == wanted {
            route
        } else {
            Route::WrongMethod
        }
    };
    if let Some(api) = path.strip_prefix("/api/v1/") {
        let parts: Vec<&str> = api.split('/').collect();
        return match parts.as_slice() {
            ["status"] => only("GET", Route::Status),
            ["state"] => only("GET", Route::State),
            ["events"] => only("GET", Route::Events),
            ["radio"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                match query_param(query, "node").filter(|s| valid_serial(s)) {
                    Some(node) => only("GET", Route::Radio(node.to_owned(), after.unwrap_or(0))),
                    None => Route::NotFound,
                }
            }
            ["inputs"] => {
                let pc = query_param(query, "computer").map(str::to_owned);
                if pc
                    .as_deref()
                    .is_some_and(|id| !crate::computers::is_computer_id(id))
                {
                    return Route::NotFound;
                }
                only("GET", Route::Inputs(pc))
            }
            ["signal"] => {
                let device = query_param(query, "device")
                    .map(|d| d.replace("%3A", ":").replace("%3a", ":"))
                    .and_then(|d| parse_address(&d));
                only("GET", Route::Signal(device))
            }
            ["log"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                only("GET", Route::Log(after.unwrap_or(0)))
            }
            ["switch2-wake"] => only("POST", Route::WakeSwitch2),
            ["tvs", "search"] => only("POST", Route::FindTvs),
            ["tvs", "pair"] => only("POST", Route::PairTv),
            ["tvs", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchTv((*id).to_owned()),
                "DELETE" => Route::RemoveTv((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["capture"] => {
                let number = |name| query_param(query, name).and_then(|a| a.parse().ok());
                match method {
                    "GET" => {
                        Route::Capture(number("after").unwrap_or(0), number("log").unwrap_or(0))
                    }
                    "POST" => Route::StartCapture,
                    _ => Route::WrongMethod,
                }
            }
            ["logs"] => only("GET", Route::LogDays),
            ["logs", "nodes"] => only("GET", Route::NodeLogs),
            ["logs", "nodes", key] if valid_adapter_key(key) => {
                let from = query_param(query, "from").and_then(|a| a.parse().ok());
                let old = query_param(query, "old") == Some("1");
                only(
                    "GET",
                    Route::NodeLog((*key).to_owned(), old, from.unwrap_or(0)),
                )
            }
            ["logs", date] if crate::web::logs::valid_date(date) => {
                let from = query_param(query, "from").and_then(|a| a.parse().ok());
                only("GET", Route::LogDay((*date).to_owned(), from.unwrap_or(0)))
            }
            ["settings"] => match method {
                "GET" => Route::GetSettings,
                "PATCH" => Route::PatchSettings,
                _ => Route::WrongMethod,
            },
            ["devices", address] => match parse_address(address) {
                Some(address) => only("PATCH", Route::PatchDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "forget"] => match parse_address(address) {
                Some(address) => only("POST", Route::ForgetDevice(address)),
                None => Route::NotFound,
            },
            ["forgotten", address] => match parse_address(address) {
                Some(address) => only("DELETE", Route::DropForgotten(address)),
                None => Route::NotFound,
            },
            ["devices", address, "reconnect"] => match parse_address(address) {
                Some(address) => only("POST", Route::ReconnectDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "buttons"] => match parse_address(address) {
                Some(address) => only("POST", Route::DeviceButtons(address)),
                None => Route::NotFound,
            },
            ["automations"] => only("POST", Route::AddAutomation),
            ["automations", "try"] => only("POST", Route::TryAutomation),
            ["automations", "asks", id] if quick::valid_id(id) => {
                only("POST", Route::AnswerAutomation((*id).to_owned()))
            }
            ["automations", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchAutomation((*id).to_owned()),
                "DELETE" => Route::RemoveAutomation((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["programs"] => only("POST", Route::ReportPrograms),
            ["popup"] => {
                let after = query_param(query, "after").and_then(|a| a.parse().ok());
                only("GET", Route::Popup(after))
            }
            ["programs", id] if crate::computers::is_computer_id(id) => {
                only("POST", Route::ListPrograms((*id).to_owned()))
            }
            ["coverage"] => match method {
                "POST" => Route::AddSpot,
                "DELETE" => Route::RemoveSpot(None),
                _ => Route::WrongMethod,
            },
            ["coverage", id] => match method {
                "PATCH" => Route::PlaceSpot((*id).to_owned()),
                "DELETE" => Route::RemoveSpot(Some((*id).to_owned())),
                _ => Route::WrongMethod,
            },
            ["floor-plan"] => only("POST", Route::SetFloorPlan),
            ["button-profiles"] => only("POST", Route::AddButtons),
            ["button-profiles", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchButtons((*id).to_owned()),
                "DELETE" => Route::RemoveButtons((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["console-names"] => only("POST", Route::AddConsoleName),
            ["console-names", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchConsoleName((*id).to_owned()),
                "DELETE" => Route::RemoveConsoleName((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["console-presets"] => only("POST", Route::AddConsolePreset),
            ["console-presets", id, "reset"] if preset_id(id) => {
                only("POST", Route::ResetConsolePreset((*id).to_owned()))
            }
            ["console-presets", id] if preset_id(id) => match method {
                "PATCH" => Route::PatchConsolePreset((*id).to_owned()),
                "DELETE" => Route::RemoveConsolePreset((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["rooms"] => only("POST", Route::AddRoom),
            ["rooms", "order"] => only("POST", Route::OrderRooms),
            ["rooms", "place"] => only("POST", Route::PlaceInRoom),
            ["rooms", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchRoom((*id).to_owned()),
                "DELETE" => Route::RemoveRoom((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["sent-keys"] => only("POST", Route::AddSentKeys),
            ["sent-keys", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchSentKeys((*id).to_owned()),
                "DELETE" => Route::RemoveSentKeys((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["sent-keys", id, "run"] if quick::valid_id(id) => {
                only("POST", Route::RunSentKeys((*id).to_owned()))
            }
            ["quick-switches"] => only("POST", Route::AddQuickSwitch),
            ["quick-switches", id] if quick::valid_id(id) => match method {
                "PATCH" => Route::PatchQuickSwitch((*id).to_owned()),
                "DELETE" => Route::RemoveQuickSwitch((*id).to_owned()),
                _ => Route::WrongMethod,
            },
            ["quick-switches", id, "run"] if quick::valid_id(id) => {
                only("POST", Route::RunQuickSwitch((*id).to_owned()))
            }
            ["devices", address, "play-here"] => match parse_address(address) {
                Some(address) => only("POST", Route::PlayHere(address)),
                None => Route::NotFound,
            },
            ["devices", address, "borrow"] => match parse_address(address) {
                Some(address) => only("POST", Route::Borrow(address)),
                None => Route::NotFound,
            },
            ["devices", address, "borrow", "keep"] => match parse_address(address) {
                Some(address) => only("POST", Route::KeepLoan(address)),
                None => Route::NotFound,
            },
            ["devices", address, "give-back"] => match parse_address(address) {
                Some(address) => only("POST", Route::GiveBack(address)),
                None => Route::NotFound,
            },
            ["devices", address, "node"] => match parse_address(address) {
                Some(address) => only("POST", Route::ConnectThrough(address)),
                None => Route::NotFound,
            },
            ["devices", address, "reconnect-bluetooth"] => match parse_address(address) {
                Some(address) => only("POST", Route::ReconnectBluetooth(address)),
                None => Route::NotFound,
            },
            ["devices", address, "disconnect-bluetooth"] => match parse_address(address) {
                Some(address) => only("POST", Route::DisconnectBluetooth(address)),
                None => Route::NotFound,
            },
            ["devices", address, "identify"] => match parse_address(address) {
                Some(address) => only("POST", Route::IdentifyDevice(address)),
                None => Route::NotFound,
            },
            ["devices", address, "diagnose", "keys"] => match parse_address(address) {
                Some(address) => only("GET", Route::DiagnoseKeys(address)),
                None => Route::NotFound,
            },
            ["devices", address, "diagnose"] => match parse_address(address) {
                Some(address) => only("GET", Route::DiagnoseDevice(address)),
                None => Route::NotFound,
            },
            ["scan"] => match method {
                "POST" => Route::StartScan,
                "DELETE" => Route::StopScan,
                _ => Route::WrongMethod,
            },
            ["scan", "results"] => only("DELETE", Route::ClearScan),
            ["pair"] => match method {
                "POST" => Route::Pair,
                "DELETE" => Route::DismissPair,
                _ => Route::WrongMethod,
            },
            ["pair", "input"] => only("POST", Route::PairInput),
            ["nodes", serial, "settings"] if valid_serial(serial) => {
                only("POST", Route::NodeSettings((*serial).to_owned()))
            }
            ["nodes", serial, "identify"] if valid_serial(serial) => {
                only("POST", Route::IdentifyNode((*serial).to_owned()))
            }
            ["nodes", serial, "tv"] if valid_serial(serial) => {
                only("POST", Route::NodeTv((*serial).to_owned()))
            }
            ["nodes", serial, "pad"] if valid_serial(serial) => {
                only("POST", Route::NodePad((*serial).to_owned()))
            }
            ["nodes", serial, "restart"] if valid_serial(serial) => {
                only("POST", Route::RestartNode((*serial).to_owned()))
            }
            ["nodes", serial, "identity"] if valid_serial(serial) => {
                only("POST", Route::NodeIdentity((*serial).to_owned()))
            }
            ["nodes", serial, "forget"] if valid_serial(serial) => {
                only("POST", Route::ForgetNode((*serial).to_owned()))
            }
            ["serial", "flash"] => only("POST", Route::FlashSerial),
            ["upgrade"] => only("POST", Route::Upgrade),
            ["upgrade", "all"] => only("POST", Route::UpgradeAll),
            ["adapters"] => only("GET", Route::Adapters),
            ["adapters", key, "use"] if valid_adapter_key(key) => {
                only("POST", Route::UseAdapter((*key).to_owned()))
            }
            ["adapters", key, "remove"] if valid_adapter_key(key) => {
                only("POST", Route::RemoveAdapter((*key).to_owned()))
            }
            ["adapters", key, action @ ("start" | "stop" | "restart")]
                if valid_adapter_key(key) =>
            {
                let action = match *action {
                    "start" => "start",
                    "stop" => "stop",
                    _ => "restart",
                };
                only("POST", Route::AdapterAction((*key).to_owned(), action))
            }
            ["boards", drive, "flash"] if boards::valid_drive(drive) => {
                only("POST", Route::FlashBoard(drive.to_ascii_uppercase()))
            }
            ["nodes", serial, "update"] if valid_serial(serial) => {
                only("POST", Route::UpdateNode((*serial).to_owned()))
            }
            ["nodes", serial, "borrow"] if valid_serial(serial) => {
                only("POST", Route::BorrowNode((*serial).to_owned()))
            }
            ["nodes", serial, "solo"] if valid_serial(serial) => {
                only("POST", Route::SoloNode((*serial).to_owned()))
            }
            ["nodes", serial, "bluetooth"] if valid_serial(serial) => {
                only("POST", Route::SetNodeBluetooth((*serial).to_owned()))
            }
            ["nodes", serial, "wifi"] if valid_serial(serial) => match method {
                "POST" => Route::SetNodeWifi((*serial).to_owned()),
                "DELETE" => Route::ForgetNodeWifi((*serial).to_owned()),
                _ => Route::WrongMethod,
            },
            ["wifi", "change"] => only("POST", Route::ChangeWifi),
            ["rebalance"] => match method {
                "GET" => Route::PreviewRebalance,
                "POST" => Route::Rebalance,
                _ => Route::WrongMethod,
            },
            ["wifi", "saved"] => match method {
                "POST" => Route::SaveWifi,
                "DELETE" => Route::ForgetSavedWifi,
                _ => Route::WrongMethod,
            },
            ["nodes", serial, "look"] if valid_serial(serial) => {
                only("PATCH", Route::NodeLook((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "change"] if valid_serial(serial) => {
                only("POST", Route::ChangeNodeWifi((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "scan"] if valid_serial(serial) => {
                only("POST", Route::ScanNodeWifi((*serial).to_owned()))
            }
            ["nodes", serial, "wifi", "phone"] if valid_serial(serial) => {
                only("POST", Route::NodeSetupNetwork((*serial).to_owned()))
            }
            _ => Route::NotFound,
        };
    }
    match assets::find(path) {
        Some(asset) => only("GET", Route::Asset(asset)),
        None => Route::NotFound,
    }
}

/// The sign-in path, only over the network.
pub(super) const SIGN_IN: &str = "/api/v1/lan/sign-in";

/// `url` without its query.
pub(super) fn path_of(url: &str) -> &str {
    url.split_once('?').map_or(url, |(p, _)| p)
}

/// Whether `id` can be a console preset's: a built-in one's, or an added
/// one's.
fn preset_id(id: &str) -> bool {
    crate::console::presets::find(id).is_some() || quick::valid_id(id)
}

pub(super) fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// `%XX`-decoded `text` (as `encodeURIComponent` makes it), if it is
/// valid UTF-8 with valid escapes.
pub(super) fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A node serial as the URL gives it: 1 to 32 ASCII letters and digits.
/// Whether a request reads a server's log, log files or diagnostics, or is
/// about its capture, which has log lines too.
pub(super) fn about_logs(method: &str, url: &str) -> bool {
    (method, path_of(url)) == ("POST", "/api/v1/diagnostics")
        || matches!(
            route(method, url),
            Route::Log(_)
                | Route::LogDays
                | Route::LogDay(..)
                | Route::NodeLogs
                | Route::NodeLog(..)
                | Route::Capture(..)
                | Route::StartCapture
        )
}

/// An adapter's key on the adapters page (adapters::key): 12 hex digits.
fn valid_adapter_key(text: &str) -> bool {
    text.len() == 12
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) fn valid_serial(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}
