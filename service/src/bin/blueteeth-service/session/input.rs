//! Input reports: from the node to the virtual device or the console, with
//! what the owner's settings change on the way.

use super::*;

impl Session<'_> {
    /// An input report of a device that plays here.
    /// `at`: when it was sent and when it came; `again`: made here, for turbo or a macro.
    pub(super) fn input(&mut self, dev: u8, mut report: Vec<u8>, at: At) {
        let (node, options) = (self.node, self.options);
        let At {
            timestamp,
            received,
            again,
        } = at;
        let Some((handle, converter)) = self.presenting.devices.get_mut(&dev) else {
            debug!("node {node}: report for unknown dev {dev}");
            return;
        };
        let announced = self.presenting.announced.get(&dev);
        let cell = converter
            .shared_tuning()
            .or_else(|| announced.map(|(_, choices)| choices.tuning.clone()))
            .unwrap_or_default();
        let mut tuning = cell.get();
        if converter.touchpad().is_some() {
            let at = announced.and_then(|(_, choices)| choices.console.as_deref());
            let mouse = at.is_some_and(|at| options.shared.consoles().has_mouse(at));
            tuning.touch = tuning.touch.settle(at.map(|_| tuning.console), mouse);
        }
        let mut touch = touchpad::Effects::default();
        let mut controls = None;
        let pressed = self.quick.watch.raw(dev, &report);
        if pressed.is_some() {
            self.quick.watch.keep_back(dev, &mut report);
        }
        let testing = self
            .testers
            .device(options, self.presenting.announced.get(&dev));
        if let Some((address, announced)) = &testing {
            self.testers.keys(options, address, announced, &report);
        }
        // A Test page is told where the sticks are without it.
        let dead_zone = tuning.deadzone;
        if testing.is_some() {
            tuning.deadzone = 0;
        }
        // A TV box takes what one without a profile says itself.
        let tv = announced.and_then(|(_, choices)| choices.tv.clone());
        let own = (tv.is_some() && !converter.presents_xbox360()).then(|| report.clone());
        let as_is = announced.is_some_and(|(_, choices)| choices.as_is);
        let passed_on = (as_is && !again).then(|| report.clone());
        // Only reports that say what is held are kept for turbo and macros.
        let raw = (!again && cell.has_actions()).then(|| report.clone());
        let made = match self.made.take() {
            Some(made) if again => Some(made),
            _ => converter.input(report, tuning),
        };
        if !again && !cell.has_actions() {
            cell.taken();
        }
        if let Some((endpoint, mut report)) = made {
            if let Some(raw) = raw.filter(|_| converter.says_held(&report)) {
                let last = Last {
                    report: raw,
                    made: (!converter.made_anew()).then(|| (endpoint, report.clone())),
                    timestamp,
                };
                self.repeats.keep(dev, &cell, last);
            }
            if let Some((address, _)) = &testing {
                if let Some(sticks) = converter.sticks(&report) {
                    options.shared.test_sticks(address, sticks);
                }
                tuning.deadzone = dead_zone;
                converter.dead_zone(&mut report, dead_zone);
            }
            // As pressed: quick switches and idle go by those.
            controls = converter.controls(&report);
            tuning.buttons = converter.buttons_now(&report, &tuning, &cell);
            converter.remap(&mut report, &tuning);
            if let Some(pad) = converter.touchpad() {
                let own = !converter.presents_xbox360();
                let reader = self.presenting.touching.entry(dev).or_default();
                touch = reader.read(pad, &tuning.touch, own, timestamp);
                if !touch.leaves_controls() {
                    if let Some(mut state) = State::parse(&report) {
                        touch.apply(&mut state);
                        report = state.report().to_vec();
                    }
                }
            }
            if let Some((address, announced)) = &testing {
                let (motion, touches) = test_data::of_report(announced, &report);
                // What a console is told, for one playing there.
                let motion = motion.or_else(|| converter.motion().as_ref().map(test_data::of_pad));
                if motion.is_some() || touches.is_some() {
                    let right = converter
                        .right_motion()
                        .and_then(|full| test_data::of_switch(&full));
                    options.shared.test_motion(address, motion, right, touches);
                }
            }
            if announced.is_some_and(|(_, choices)| !choices.on_computer()) {
                // Nothing here is plugged in to send it to.
            } else {
                if converter.presents_xbox360() {
                    blueteeth::xbox360::without_share(&mut report);
                }
                if let Err(e) = handle.send_input(endpoint, report) {
                    error!("node {node} dev {dev}: {e}");
                }
            }
        }
        let still = controls.as_ref().is_some_and(is_still);
        let pressed = pressed.or_else(|| {
            let mut held = controls.as_ref().map(pad_held)?;
            held.extend(touch.swipe.map(|way| Button::Swipe(way.name())));
            Some(held)
        });
        if let Some(held) = pressed {
            self.quick.held(options, dev, &held, self.last_frame);
        }
        let delivered = host_us();
        // A turbo press or a macro's comes from no report.
        let arrived = (!again)
            .then(|| lock_sync(&self.sync).to_host(timestamp))
            .flatten();
        let tunnel = arrived.map(|at| i64::try_from(received).unwrap_or(i64::MAX) - at);
        if let (Some(arrived), Some(tunnel)) = (arrived, tunnel) {
            let stats = self.latency.entry(dev).or_default();
            stats.tunnel.add(tunnel);
            stats
                .delivered
                .add(i64::try_from(delivered).unwrap_or(i64::MAX) - arrived);
        }
        let battery = converter.battery();
        let now = Instant::now();
        let controls = controls.map(|controls| {
            let activity = self
                .idle
                .activity
                .entry(dev)
                .or_insert_with(|| Activity::new(now));
            let changed = activity.input(&controls, now);
            if touch.touched {
                activity.used(now);
            }
            let mut held = converter.remapped(&controls, &tuning);
            touch.apply(&mut held);
            (held, changed || touch.touched)
        });
        let faces = converter.console_faces(&tuning);
        let serial = self
            .presenting
            .announced
            .get(&dev)
            .and_then(|(_, choices)| choices.console.clone());
        if let (Some(moved), None, None) = (touch.mouse, &serial, &tv) {
            if let Some((device, _)) = self.presenting.announced.get(&dev) {
                let plug = || plug_mouse(self.server, &options.attach);
                let owner = address(&device.address);
                options.attach.mouse.moved(&owner, moved, now, plug);
            }
        }
        if let (Some(serial), Some((held, _)), false) = (&serial, &controls, as_is) {
            let moved = touch.mouse.unwrap_or_default();
            let mut pad = PadState {
                motion: converter.motion(),
                ..pad_state(held, faces)
            };
            pad.buttons |= mouse_buttons(moved.buttons);
            self.presenting
                .hold_on_console(&options.shared, dev, serial, pad, moved, arrived);
        }
        if let Some(serial) = &serial {
            if let Some(report) = &passed_on {
                let (report, outputs) = ((report.as_slice(), still), &self.outputs);
                self.presenting
                    .pass_on(&options.shared, dev, serial, report, outputs);
            }
            if controls.as_ref().is_none_or(|(_, changed)| *changed) {
                options.shared.pads().call(serial, now);
            }
        }
        if let Some(id) = &tv {
            let pad = controls.as_ref();
            let pad = pad.map(|(held, _)| (*held, touch.mouse.unwrap_or_default()));
            self.presenting
                .hold_on_tv(&options.shared, dev, id, own.as_deref(), pad);
        }
        let buttons = controls.as_ref().map(|(held, _)| held.buttons);
        if buttons.is_some_and(|held| self.presenting.wakes_console(dev, held, now)) {
            if let Some((announced, choices)) = self.presenting.announced.get(&dev) {
                let owner = routing_owner(options, announced, choices);
                let set_to = options.shared.config().device(&address(&owner)).computer;
                options.shared.wake_pressed(&set_to);
            }
        }
        // After the report went to the PC, and never waiting for
        // the window's state to be built.
        self.later.report(dev, now, tunnel, battery, controls);
        settle(options, node, &mut self.later, false);
    }

    /// An input report of a device that plays on another computer.
    pub(super) fn routed_input(&mut self, dev: u8, report: Vec<u8>, timestamp: u32, received: u64) {
        let options = self.options;
        self.routing
            .forward(options, dev, Message::InputReport { dev, report });
        // Its delay from the node to here, though it plays elsewhere.
        let tunnel = lock_sync(&self.sync)
            .to_host(timestamp)
            .map(|at| i64::try_from(received).unwrap_or(i64::MAX) - at);
        self.later.report(dev, Instant::now(), tunnel, None, None);
    }
}
