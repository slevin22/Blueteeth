//! What a device's own buttons do besides play: quick switches, macros and
//! turbo's repeats, and the Test page's keys.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use blueteeth::hex::address_text as address;
use blueteeth::hid_kind::{self, Kind};
use blueteeth::profile::tuning::TuningCell;
use blueteeth::profile::{Choices, Converter};
use blueteeth::quick_switch::{Fired, Held as HeldButtons, Keys, Watch};
use blueteeth::test_data::Mover;
use blueteeth::traits::Traits;
use blueteeth::tunnel::message::DevConnected;
use blueteeth::web::sent_keys::{Say, AGAIN};
use blueteeth::web::Shared;

use crate::options::Options;
use crate::presenting::Presenting;

/// Quick switching for the devices one node presents here
/// (docs/quick-switching.md).
#[derive(Default)]
pub(crate) struct Quick {
    pub(crate) watch: Watch,
    /// The settings and the devices (number and bus ID) it was set up for.
    seen: Option<(u64, Vec<(u8, String)>)>,
    /// When it was last said that keys sent elsewhere are still held.
    said: Option<Instant>,
}

/// A combination on the device at `address` did something.
fn fired(shared: &std::sync::Arc<Shared>, address: &str, what: Fired) {
    let Some(id) = Shared::sent_id(&what.id) else {
        if what.down {
            shared.quick_pressed(what.id, address.to_owned());
        }
        return;
    };
    let follows = shared.sent_follows(id);
    let say = match what.down {
        true if follows => Say::Down,
        true => Say::Tap,
        false => Say::Up,
    };
    shared.keys_said(id, address, say);
}

impl Quick {
    /// When [`Self::follow`] has something to do, though nothing arrives.
    pub(crate) fn due_at(&self) -> Option<Instant> {
        let holds = self.watch.on().next().is_some();
        let again = self.said.filter(|_| holds).map(|said| said + AGAIN);
        self.watch.due_at().into_iter().chain(again).min()
    }

    /// Watches the devices with a quick switch among those presented now,
    /// and fires the holds that are over.
    pub(crate) fn follow(&mut self, options: &Options, presenting: &Presenting, now: Instant) {
        let shared = &options.shared;
        let epoch = shared.quick_epoch();
        let same = self.seen.as_ref().is_some_and(|(before, devices)| {
            *before == epoch
                && devices.len() == presenting.devices.len()
                && devices.iter().all(|(dev, busid)| {
                    let there = presenting.devices.get(dev);
                    there.is_some_and(|(handle, _)| handle.busid() == busid)
                })
        });
        if !same {
            let mut watched = BTreeSet::new();
            for (dev, (handle, converter)) in &presenting.devices {
                let Some((announced, _)) = presenting.announced.get(dev) else {
                    continue;
                };
                let address = address(&announced.address);
                let traits = Traits::of_announced(announced);
                let Some(wanted) = shared.quick_wanted(&address, &traits) else {
                    continue;
                };
                let raw = matches!(converter, Converter::Passthrough);
                let descriptor = raw.then_some(announced.descriptor.as_slice());
                let arrived = !self.seen.as_ref().is_some_and(|(_, devices)| {
                    devices
                        .iter()
                        .any(|(d, busid)| d == dev && busid == handle.busid())
                });
                self.watch
                    .watch(*dev, &address, descriptor, wanted, arrived);
                watched.insert(*dev);
            }
            self.watch.retain(|dev| watched.contains(&dev));
            let devices = presenting.devices.iter();
            let devices = devices.map(|(dev, (handle, _))| (*dev, handle.busid().to_owned()));
            self.seen = Some((epoch, devices.collect()));
        }
        for (address, what) in self.watch.due(now) {
            fired(shared, &address, what);
        }
        if self.said.is_none_or(|said| now >= said + AGAIN) {
            self.said = Some(now);
            for (address, id) in self.watch.on() {
                if let Some(id) = Shared::sent_id(id) {
                    shared.keys_said(id, address, Say::Still);
                }
            }
        }
    }

    /// The buttons held on `dev` after a report.
    pub(crate) fn held(&mut self, options: &Options, dev: u8, held: &HeldButtons, now: Instant) {
        let Some((address, all)) = self.watch.held(dev, held, now) else {
            return;
        };
        let setting_up = options.shared.quick_listening(address);
        options.shared.quick_heard(address, held);
        for what in all {
            // What is let go of is, whatever is being set up.
            if !setting_up || !what.down {
                fired(&options.shared, address, what);
            }
        }
    }
}

/// The last report of each device with turbo buttons or macros: taken again
/// when those change what it holds and the device says nothing, as many do
/// while nothing on them moves.
#[derive(Debug, Default)]
pub(crate) struct Repeats(HashMap<u8, Repeat>);

/// A device's last report.
#[derive(Debug, Clone)]
pub(crate) struct Last {
    pub(crate) report: Vec<u8>,
    /// What was made of it, before the buttons' settings.
    pub(crate) made: Option<(u8, Vec<u8>)>,
    pub(crate) timestamp: u32,
}

#[derive(Debug)]
struct Repeat {
    cell: TuningCell,
    last: Last,
    /// When it was last taken.
    at: Instant,
}

impl Repeats {
    /// A device silent for this long sends only changes.
    const SILENT: Duration = Duration::from_millis(20);

    pub(crate) fn keep(&mut self, dev: u8, cell: &TuningCell, last: Last) {
        cell.taken();
        if !cell.has_actions() {
            self.0.remove(&dev);
            return;
        }
        let repeat = Repeat {
            cell: cell.clone(),
            last,
            at: Instant::now(),
        };
        self.0.insert(dev, repeat);
    }

    pub(crate) fn only(&mut self, there: impl Fn(u8) -> bool) {
        self.0.retain(|dev, _| there(*dev));
    }

    /// When a device's last report is to be taken again.
    pub(crate) fn next_at(&self) -> Option<Instant> {
        self.0.values().filter_map(Repeat::due_at).min()
    }

    pub(crate) fn due(&mut self, now: Instant) -> Option<(u8, Last)> {
        let (dev, repeat) = self
            .0
            .iter_mut()
            .find(|(_, r)| r.due_at().is_some_and(|at| at <= now))?;
        repeat.at = now;
        repeat.cell.taken();
        Some((*dev, repeat.last.clone()))
    }
}

impl Repeat {
    fn due_at(&self) -> Option<Instant> {
        let next = self.cell.next_at(self.at)?;
        Some(next.max(self.at + Repeats::SILENT))
    }
}

/// Reads the keyboards and mice on a Test page (`blueteeth::web::testing`),
/// by address, from when it's opened until it's closed.
#[derive(Debug, Default)]
pub(crate) struct Testers(HashMap<String, Option<(Keys, Mover)>>);

impl Testers {
    /// The device `announced`, if it's on a Test page now.
    pub(crate) fn device<'a>(
        &mut self,
        options: &Options,
        announced: Option<&'a (DevConnected, Choices)>,
    ) -> Option<(String, &'a DevConnected)> {
        if !options.shared.tests_any() {
            self.0.clear();
            return None;
        }
        let (dev, _) = announced?;
        let address = address(&dev.address);
        options.shared.tests(&address).then_some((address, dev))
    }

    /// A report of it: tells what is held, for a keyboard or mouse.
    pub(crate) fn keys(
        &mut self,
        options: &Options,
        address: &str,
        dev: &DevConnected,
        report: &[u8],
    ) {
        // What kind it is, read from its descriptor once, not per report:
        // the Test page shows the rate and delay this would add to.
        if !self.0.contains_key(address) {
            let kind = hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id);
            let reads = matches!(kind, Kind::Keyboard | Kind::Mouse)
                .then(|| (Keys::new(&dev.descriptor), Mover::new(&dev.descriptor)));
            self.0.insert(address.to_owned(), reads);
        }
        let Some(Some((keys, mover))) = self.0.get_mut(address) else {
            return;
        };
        let held = keys.input(report);
        options
            .shared
            .test_keys(address, &held, mover.moved(report));
    }
}
