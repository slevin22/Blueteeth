//! The devices one node presents on this computer: built, kept, rebuilt and
//! removed.

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use blueteeth::console::{Feel, Playing};
use blueteeth::grace::Relay;
use blueteeth::hex::address_text as address;
use blueteeth::hid_kind::{self, Kind};
use blueteeth::pads::{Hear, PassedOn, Said};
use blueteeth::profile::switch::partners::{Member, Partners};
use blueteeth::profile::{self, Choices, Converter};
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::touchpad::{self, MouseMove};
use blueteeth::tunnel::message::{DevConnected, Message, PadState};
use blueteeth::tv;
use blueteeth::web::Shared;
use blueteeth::xbox360::State;
use log::{error, info};

use crate::attach::{add_device, remove_device};
use crate::grace::{depart, let_go, lock_grace, release, resume, Held, LENT};
use crate::options::Options;
use crate::players::show_connected;
use crate::routing::choices_for;
use crate::session::LINK_LOST;

/// Joy-Cons in pair mode and the device each pair is exported as.
pub(crate) type Joycons = Arc<Mutex<Partners<DeviceHandle>>>;

pub(crate) fn lock_joycons(joycons: &Joycons) -> MutexGuard<'_, Partners<DeviceHandle>> {
    joycons.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Report requests from here on are a receiver's ([`Presenting::pass_on`]),
/// with the report's ID; the service's own count up from 0.
const RECEIVER_ASKS: u16 = 0xFF00;

/// How long after a controller connects its + wakes the console it's set to,
/// also if it plays on a PC meanwhile.
const PLUS_WAKES_FOR: Duration = Duration::from_secs(60);

/// The devices a node presents, and what's needed to present them again.
/// (Joy-Con pairs, which can span nodes, are kept in [`Options::joycons`].)
#[derive(Default)]
pub(crate) struct Presenting {
    pub(crate) devices: HashMap<u8, (DeviceHandle, Converter)>,
    /// What's needed to keep each device through a gap (not Joy-Con pairs).
    pub(crate) held: HashMap<u8, Held>,
    /// What each presented device announced, and the choices it was
    /// presented with: to build it again, and to see when they change.
    pub(crate) announced: HashMap<u8, (DevConnected, Choices)>,
    /// Those that play on a game console (`blueteeth::console`), once they
    /// have sent something, and whether they keep their slot through a gap.
    /// By the virtual device it was then: one presented again is another.
    pub(crate) on_console: HashMap<u8, (Playing, bool, String)>,
    /// Those that a node passes on as they are (`blueteeth::pads`), once they
    /// have sent something.
    pub(crate) passed_on: HashMap<u8, PassedOn>,
    /// Those that play on a TV box (`blueteeth::tv`), once they have sent
    /// something, and what reads one passed through.
    pub(crate) on_tv: HashMap<u8, (tv::Playing, tv::Reader)>,
    /// The buttons that wake a console each holds, and when it first sent
    /// something.
    pub(crate) waking: HashMap<u8, (u16, Instant)>,
    /// What each one's touchpad is doing.
    pub(crate) touching: HashMap<u8, touchpad::Reader>,
}

impl Presenting {
    /// What tells `dev` from a console's other players: its address, or for
    /// a Joy-Con pair, which is one player, the virtual device both halves
    /// have. A device moved away and back is presented as another one.
    fn console_key(&self, dev: u8) -> Option<String> {
        let (handle, converter) = self.devices.get(&dev)?;
        let (announced, _) = self.announced.get(&dev)?;
        Some(if converter.pair().is_some() {
            handle.busid().to_owned()
        } else {
            address(&announced.address)
        })
    }

    /// Whether HOME or + of `dev`, which holds `buttons`, has just gone down
    /// to wake the console it's set to. A controller whose console is off
    /// comes to play on a PC after a while, where + is a game's: there it
    /// counts only soon after the controller connected.
    pub(crate) fn wakes_console(&mut self, dev: u8, buttons: u16, now: Instant) -> bool {
        use blueteeth::xbox360::button::{GUIDE, START};
        let (held, since) = self.waking.entry(dev).or_insert((0, now));
        let down = buttons & (GUIDE | START) & !*held;
        *held = buttons & (GUIDE | START);
        let fresh = now.duration_since(*since) < PLUS_WAKES_FOR;
        let waits = self
            .announced
            .get(&dev)
            .is_some_and(|(_, choices)| choices.console.is_some());
        down & GUIDE != 0 || (down != 0 && (fresh || waits))
    }

    /// Has the devices that went, or play elsewhere now, let go on the
    /// console they were on. One that went keeps its slot for `grace`.
    pub(crate) fn leave_consoles(&mut self, grace: Duration) {
        let mut on_console = std::mem::take(&mut self.on_console);
        on_console.retain(|dev, (playing, returns, _)| {
            let Some(key) = self.console_key(*dev) else {
                if *returns {
                    playing.keep_slot(grace);
                }
                return false;
            };
            let choices = self.announced.get(dev).map(|(_, choices)| choices);
            let console = choices.and_then(|choices| choices.console.as_deref());
            console.is_some_and(|serial| playing.is(serial, &key))
        });
        self.on_console = on_console;
    }

    /// Has the devices that went, or play elsewhere now, let go where a node
    /// passed them on as they are.
    pub(crate) fn leave_pads(&mut self) {
        let announced = &self.announced;
        self.passed_on.retain(|dev, passed| {
            let choices = announced.get(dev).map(|(_, choices)| choices);
            let choices = choices.filter(|choices| choices.as_is);
            let node = choices.and_then(|choices| choices.console.as_deref());
            node.is_some_and(|serial| passed.is(serial))
        });
    }

    /// Node `serial` passes `dev`'s `report` on as it is. `still`: nothing is
    /// held in it. What the receiver says goes to the device by `outputs`.
    pub(crate) fn pass_on(
        &mut self,
        shared: &Shared,
        dev: u8,
        serial: &str,
        (report, still): (&[u8], bool),
        outputs: &Sender<Message>,
    ) {
        let Some((announced, _)) = self.announced.get(&dev) else {
            return;
        };
        let passed = self.passed_on.entry(dev).or_insert_with(|| {
            shared.pad_learns(serial, announced);
            let outputs = outputs.clone();
            let hear: Hear = Arc::new(move |said| {
                let _ = outputs.send(match said {
                    Said::Report(report_type, report) => Message::OutputReport {
                        dev,
                        report_type,
                        report,
                    },
                    Said::Ask(report_type, report_id) => Message::GetReport {
                        dev,
                        report_type,
                        report_id,
                        request: RECEIVER_ASKS | u16::from(report_id),
                    },
                });
            });
            shared.pads().play(serial, announced, hear)
        });
        passed.input(report, still);
    }

    /// The answer of `dev` to what its receiver asked. Whether `request` was
    /// that.
    pub(crate) fn receiver_answered(
        &self,
        dev: u8,
        request: u16,
        report_type: u8,
        report: &[u8],
    ) -> bool {
        let passed = self
            .passed_on
            .get(&dev)
            .filter(|_| request >= RECEIVER_ASKS);
        if let Some(passed) = passed {
            passed.answer(report_type, report);
        }
        passed.is_some()
    }

    /// Has the devices that went, or play elsewhere now, let go on the TV box
    /// they were on.
    pub(crate) fn leave_tvs(&mut self) {
        let mut on_tv = std::mem::take(&mut self.on_tv);
        on_tv.retain(|dev, (playing, _)| {
            let choices = self.announced.get(dev).map(|(_, choices)| choices);
            let id = choices.and_then(|choices| choices.tv.as_deref());
            let key = self.console_key(*dev);
            id.zip(key).is_some_and(|(id, key)| playing.is(id, &key))
        });
        self.on_tv = on_tv;
    }

    /// Lets go of what every controller holds, wherever it plays: the node has
    /// gone quiet, and may not be back. They stay; their next report says what
    /// is held again. Not for keyboards and mice, which report only changes: a
    /// key held through a short gap would stay let go.
    pub(crate) fn let_go_all(&mut self, node: &str) {
        for (dev, (announced, _)) in &self.announced {
            let kind = hid_kind::classify(
                &announced.descriptor,
                announced.id_source,
                announced.vendor_id,
            );
            if kind != Kind::Controller {
                continue;
            }
            if let Some(device) = self.devices.get(dev) {
                let_go(node, *dev, device, &announced.descriptor);
            }
            if let Some((playing, ..)) = self.on_console.get_mut(dev) {
                playing.hold(PadState::still(), None);
            }
            if let Some((playing, _)) = self.on_tv.get(dev) {
                playing.hold(tv::Holding::default(), MouseMove::default());
            }
            if let Some(passed) = self.passed_on.get(dev) {
                passed.let_go();
            }
        }
    }

    /// What `dev` holds goes to TV box `id`: a controller's `pad`, or what its
    /// own `report` says.
    pub(crate) fn hold_on_tv(
        &mut self,
        shared: &Shared,
        dev: u8,
        id: &str,
        report: Option<&[u8]>,
        pad: Option<(State, MouseMove)>,
    ) {
        let (Some(key), Some((announced, _))) = (self.console_key(dev), self.announced.get(&dev))
        else {
            return;
        };
        let (playing, reader) = self.on_tv.entry(dev).or_insert_with(|| {
            let reader = tv::Reader::new(&announced.descriptor);
            (shared.tvs().play(id, &key), reader)
        });
        let address = address(&announced.address);
        let keys = shared.tvs().keys_of(&address);
        let (mut holding, moved) = match (pad, report) {
            (Some((pad, moved)), _) => (tv::from_pad(pad, moved.buttons), moved),
            (None, Some(report)) => reader.input(report, &keys),
            (None, None) => return,
        };
        if shared.quick_listening(&address) {
            holding = tv::Holding::default(); // pressed for the window
        }
        playing.set_keys(keys);
        playing.hold(holding, moved);
    }

    /// What `dev` holds goes to its console. A Joy-Con pair is one player:
    /// it goes by the virtual device, which both halves have.
    #[allow(clippy::too_many_arguments)] // what one report says
    pub(crate) fn hold_on_console(
        &mut self,
        shared: &Shared,
        dev: u8,
        serial: &str,
        pad: PadState,
        moved: MouseMove,
        arrived: Option<i64>,
    ) {
        let Some(key) = self.console_key(dev) else {
            return;
        };
        let Some((handle, converter)) = self.devices.get(&dev) else {
            return;
        };
        // Presented again: what the console asks goes to the new device. The
        // place stays its own.
        let again = |(_, _, busid): &(Playing, bool, String)| busid != handle.busid();
        if self.on_console.get(&dev).is_some_and(again) {
            if let Some((mut playing, ..)) = self.on_console.remove(&dev) {
                playing.keep_slot(shared.grace_period().max(Duration::from_secs(1)));
            }
        }
        self.on_console
            .entry(dev)
            .or_insert_with(|| {
                let device = handle.clone();
                let feel: Feel = Arc::new(move |output| device.console_output(output));
                // Its slot is that of the number chosen for it, whose colour
                // the console has.
                let owner = self.announced.get(&dev).map(|(d, _)| address(&d.address));
                let number = owner.and_then(|a| shared.config().device(&a).player_on_consoles());
                let playing = shared.consoles().play(serial, &key, Some(feel));
                let playing = playing.as_player(number);
                (
                    playing,
                    converter.pair().is_none(),
                    handle.busid().to_owned(),
                )
            })
            .0
            .hold_and_move(pad, moved, arrived);
    }

    /// Presents a device that has just connected (and isn't back from its
    /// grace period): a Joy-Con in pair mode joins the pair device its
    /// partner is in, on any node (`blueteeth::profile::switch::partners`),
    /// else the device is exported. Returns whether its reports should be
    /// read.
    pub(crate) fn present(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
        choices: Choices,
    ) -> bool {
        let member = profile::joycon_role(dev, &choices).map(|side| Member {
            node: node.to_owned(),
            dev: dev.dev,
            address: dev.address,
            side,
            chosen: choices.joycon_partner,
        });
        // Held through the export, so two halves connecting at once through
        // two nodes can't each start a pair device of their own.
        let mut book = lock_joycons(&options.joycons);
        if let Some(member) = &member {
            if let Some((pair, handle)) = book.plan(member) {
                let converter = pair.join_as(
                    dev,
                    member.side,
                    outputs.clone(),
                    choices.xbox360,
                    choices.tuning.clone(),
                );
                book.add(member.clone(), pair, handle.clone());
                let partner = book.partner(&dev.address);
                drop(book);
                info!(
                    "node {node} dev {}: {} \"{}\" joined {} ({}){}",
                    dev.dev,
                    address(&dev.address),
                    options.shared.device_label(&dev.address),
                    handle.busid(),
                    converter.family(),
                    partner.map_or_else(String::new, |p| format!(" with {}", address(&p)))
                );
                let joined = (handle, Converter::Switch(Box::new(converter)));
                show_connected(options, node, dev, &joined);
                self.devices.insert(dev.dev, joined);
                self.announced.insert(dev.dev, (dev.clone(), choices));
                return false;
            }
        }
        let relay = Relay::new(outputs.clone(), dev.dev);
        match add_device(
            &options.shared.device_label(&dev.address),
            server,
            &options.attach,
            node,
            dev,
            relay.sender(),
            &choices,
        ) {
            Ok(added) => {
                if let (Some(member), Some(pair)) = (member, added.1.pair()) {
                    book.add(member, pair, added.0.clone());
                }
                drop(book);
                self.held.insert(dev.dev, Held::new(dev, relay, &choices));
                show_connected(options, node, dev, &added);
                self.devices.insert(dev.dev, added);
                self.announced.insert(dev.dev, (dev.clone(), choices));
                true
            }
            Err(e) => {
                error!("node {node} dev {}: can't export: {e}", dev.dev);
                false
            }
        }
    }

    /// A device kept while it was away ([`depart`]) carries on, if it can
    /// ([`resume`]). Returns whether it does.
    pub(crate) fn carry_on(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
        choices: &Choices,
    ) -> bool {
        let parked = lock_grace(&options.grace).take(&dev.address);
        let Some(parked) = parked else {
            return false;
        };
        match resume(node, dev, parked, outputs, choices) {
            Ok((resumed, kept)) => {
                show_connected(options, node, dev, &resumed);
                self.devices.insert(dev.dev, resumed);
                self.held.insert(dev.dev, kept);
                self.announced
                    .insert(dev.dev, (dev.clone(), choices.clone()));
                true
            }
            Err(parked) => {
                info!(
                    "node {node} dev {}: back, but not as the same device",
                    dev.dev
                );
                let handle = &parked.device.0;
                remove_device(server, &options.attach, &parked.node, parked.dev, handle);
                false
            }
        }
    }

    /// Takes a device out that another computer borrows: its virtual device
    /// stays until it's back.
    pub(crate) fn lend(&mut self, server: &Server, options: &Options, node: &str, dev: u8) {
        if let Some((_, converter)) = self.devices.get_mut(&dev) {
            let (tx, rx) = mpsc::channel();
            converter.stop_rumble(dev, &tx);
            for message in rx.try_iter() {
                options.shared.send_to_node(node, message);
            }
        }
        self.disconnected(server, options, node, dev, LENT);
    }

    /// Takes a device out and releases its virtual device (unless the
    /// other Joy-Con of its pair keeps it).
    pub(crate) fn release(&mut self, server: &Server, options: &Options, node: &str, dev: u8) {
        let held = self.held.remove(&dev);
        if let Some(mut old) = self.devices.remove(&dev) {
            let (tx, rx) = mpsc::channel();
            old.1.stop_rumble(dev, &tx);
            for message in rx.try_iter() {
                options.shared.send_to_node(node, message);
            }
            if let Some((announced, _)) = self.announced.get(&dev) {
                let_go(node, dev, &old, &announced.descriptor);
            }
            release(
                server,
                &options.attach,
                node,
                dev,
                &old,
                held.as_ref(),
                &options.joycons,
            );
        }
    }

    /// Releases every device: the node is gone. A link over the network
    /// that is `lost`, or a main computer's (protocol/tunnel.md §19) ending,
    /// isn't each device leaving: its devices leave as on a lost Bluetooth
    /// link (`0x08`), so they're kept for the grace period and taken back
    /// when the node has connected again. A node unplugged from USB is gone.
    pub(crate) fn release_all(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        lost: bool,
    ) {
        let devs: Vec<u8> = self.devices.keys().copied().collect();
        let keep = lost || options.shared.is_computer_link(node);
        for dev in devs {
            if keep {
                self.disconnected(server, options, node, dev, LINK_LOST);
            } else {
                self.release(server, options, node, dev);
            }
        }
        lock_joycons(&options.joycons).take_asks(node);
    }

    /// A device disconnected: it leaves, kept for the grace period if it
    /// can be (`depart`).
    pub(crate) fn disconnected(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: u8,
        reason: u8,
    ) {
        let announced = self.announced.remove(&dev);
        let Some(gone) = self.devices.remove(&dev) else {
            return;
        };
        if let (LENT, Some((d, _))) = (reason, &announced) {
            let mut model = options.shared.model();
            model.device_lent(&address(&d.address), Instant::now());
        }
        if let Some((announced, _)) = &announced {
            let_go(node, dev, &gone, &announced.descriptor);
        }
        let kept = self.held.remove(&dev);
        // Asked for from the window: held whatever the reason (§16).
        let asked =
            announced.is_some_and(|(d, _)| options.shared.bluetooth_drop_disconnected(&d.address));
        depart(server, options, node, (dev, reason), gone, kept, asked);
    }

    /// The device presented for `address`, if any.
    pub(crate) fn dev_of(&self, address: &[u8; 6]) -> Option<u8> {
        self.announced
            .iter()
            .find(|(dev, (d, _))| d.address == *address && self.devices.contains_key(dev))
            .map(|(dev, _)| *dev)
    }

    /// The devices the current settings would present otherwise than they
    /// are.
    pub(crate) fn changed(&self, options: &Options) -> Vec<u8> {
        let mut changed: Vec<u8> = self
            .announced
            .iter()
            .filter(|(dev, (d, used))| {
                self.devices.contains_key(dev)
                    && !profile::same_presentation(d, used, &choices_for(options, d))
            })
            .map(|(dev, _)| *dev)
            .collect();
        changed.sort_unstable();
        changed
    }

    /// Unplugs the virtual devices of `devs` and plugs freshly built ones
    /// in, with the current settings, as if each had just connected; the
    /// other Joy-Con of a pair among them too (by its own node if it's on
    /// another), so the pair is rebuilt (or split, or joined). Bluetooth isn't touched. Returns the devices
    /// whose reports should be read.
    pub(crate) fn rebuild(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        devs: &[u8],
        outputs: &Sender<Message>,
    ) -> Vec<u8> {
        let mut chosen: BTreeSet<u8> = devs
            .iter()
            .copied()
            .filter(|dev| self.devices.contains_key(dev) && self.announced.contains_key(dev))
            .collect();
        // A Joy-Con's pair is split: its other half is presented again too,
        // here or by its own node. Here, it goes first, so a half whose
        // setting changed finds it waiting (and, on automatic, rejoins it).
        let mut partners = BTreeSet::new();
        {
            let mut book = lock_joycons(&options.joycons);
            for dev in chosen.clone() {
                for (other_node, other) in book.split(node, dev) {
                    match (other_node == node).then(|| self.dev_of(&other)).flatten() {
                        Some(other) if !chosen.contains(&other) => {
                            partners.insert(other);
                        }
                        Some(_) => {}
                        None => book.ask(&other_node, other),
                    }
                }
            }
        }
        chosen.extend(&partners);
        for &dev in &chosen {
            self.release(server, options, node, dev);
        }
        let mut read = Vec::new();
        let order = partners
            .iter()
            .chain(chosen.iter().filter(|dev| !partners.contains(dev)));
        for &dev in order {
            let Some((announced, _)) = self.announced.remove(&dev) else {
                continue;
            };
            let choices = choices_for(options, &announced);
            if self.present(server, options, node, &announced, outputs, choices) {
                read.push(dev);
            }
            if !self.devices.contains_key(&dev) {
                options.shared.model().device_disconnected(node, dev);
            }
        }
        read
    }
}
