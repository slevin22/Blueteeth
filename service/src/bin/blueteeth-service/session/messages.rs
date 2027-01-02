//! What a node says, and what's done about it.

use super::*;

/// An `ERROR`'s code: the node can't do what was asked (§6).
const REPORT_REFUSED: u8 = 4;

impl Session<'_> {
    /// Handles what arrived.
    pub(super) fn take(&mut self, arrived: Arrived) {
        let Arrived {
            message,
            timestamp,
            again,
        } = arrived;
        let received = host_us();
        if let Some(message) = self.screened(message) {
            self.on_message(
                message,
                At {
                    timestamp,
                    received,
                    again,
                },
            );
        }
    }

    /// A message that is the session's to handle: not those that an update,
    /// a pairing or the window takes.
    fn screened(
        &mut self,
        message: Result<Message, MessageError>,
    ) -> Option<Result<Message, MessageError>> {
        let (node, options) = (self.node, self.options);
        // Only input waits for the model; anything else finds it up to date.
        settle(
            options,
            node,
            &mut self.later,
            !matches!(message, Ok(Message::InputReport { .. })),
        );
        if let (Ok(message), Some(updater)) = (&message, self.update.as_mut()) {
            let actions = updater.on_message(message, Instant::now());
            apply_update(
                node,
                &mut self.update,
                actions,
                &self.outputs,
                &options.shared,
            );
        }
        if let Ok(Message::InputReport { dev, report }) = &message {
            let ended = self
                .remembering
                .get_mut(dev)
                .and_then(|(_, pairing)| pairing.input(report, Instant::now()));
            if let Some(outcome) = ended {
                if let Some((held, _)) = self.remembering.remove(dev) {
                    options
                        .shared
                        .switch2_host_ended(node, &held.address, outcome);
                    self.allowed.push(held);
                }
                return None;
            }
        }
        // Pairing, bonds and node settings (protocol/tunnel.md §12-13); not
        // for a main computer.
        match message.map(|m| {
            if self.computer {
                Some(m)
            } else {
                options.shared.radio_message(node, m)
            }
        }) {
            Ok(Some(message)) => Some(Ok(message)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }

    /// Each kind of message has its own method, but the shortest.
    fn on_message(&mut self, message: Result<Message, MessageError>, at: At) {
        let (node, options) = (self.node, self.options);
        let At {
            timestamp,
            received,
            ..
        } = at;
        match message {
            // Sharing between computers (clusters): answered on this link.
            Ok(message @ Message::Cluster { .. }) if self.computer => {
                for reply in options.shared.computers().cluster_in(node, false, &message) {
                    let _ = self.outputs.send(reply);
                }
            }
            Ok(message @ Message::Share { .. }) if self.computer => {
                for reply in options.shared.computers().share_in(node, false, &message) {
                    let _ = self.outputs.send(reply);
                }
            }
            Ok(Message::Hello(hello)) => self.hello(&hello),
            Ok(Message::NetSetupDone { status }) => self.net_setup_done(status),
            Ok(Message::Slots { link_slot, slots }) => self.slots(link_slot, &slots),
            Ok(Message::SlotResult {
                slot,
                status,
                counter,
            }) => info!(
                "node {node}: key slot {slot}: {} (status {status}, change {counter})",
                slot_status_text(status)
            ),
            Ok(Message::WifiSetupDone { status }) => match status {
                0 => info!("node {node}: Wi-Fi network stored; joining"),
                _ => info!("node {node}: Wi-Fi network refused (status {status})"),
            },
            Ok(Message::WifiChangeState { id, state, why }) if !self.computer => {
                self.wifi_change(Said { id, state, why })
            }
            Ok(Message::BluetoothState { enabled }) => self.bluetooth_state(enabled),
            Ok(Message::WifiStatus(status)) => {
                debug!(
                    "node {node}: Wi-Fi status {}, link {}",
                    status.link_status, status.net
                );
                options.shared.model().node_wifi(node, status);
            }
            Ok(Message::SetupNetwork { ssid, password }) if !self.computer => {
                if let Some(keys) = &options.keys {
                    if let Err(e) = keys.keep_setup_network(node, &ssid, &password) {
                        warn!("node {node}: can't keep its phone set-up password: {e}");
                    }
                }
            }
            Ok(Message::WifiScanResult { status, networks }) => {
                self.wifi_scan_result(status, networks)
            }
            Ok(Message::DevConnected(dev)) => self.device_connected(dev),
            Ok(Message::DevDisconnected { dev, reason }) => self.device_disconnected(dev, reason),
            Ok(Message::InputReport { dev, report }) if self.routing.devices.contains_key(&dev) => {
                self.routed_input(dev, report, timestamp, received);
            }
            Ok(Message::ConsoleStatus {
                attached,
                asleep,
                asked,
            }) if !self.computer => self.console_status(attached, asleep, asked),
            Ok(Message::PadStatus(link)) if !self.computer => self.pad_status(link),
            Ok(Message::PadReport {
                report_type,
                report,
            }) if !self.computer => {
                options
                    .shared
                    .pads()
                    .said(node, pads::Said::Report(report_type, report));
            }
            Ok(Message::PadAsk { report_type, id }) if !self.computer => {
                options
                    .shared
                    .pads()
                    .said(node, pads::Said::Ask(report_type, id));
            }
            Ok(Message::ConsoleOutput(wants)) => {
                if let Some(console) = &self.console {
                    console.wants(wants);
                }
            }
            Ok(Message::ConsoleInputAck {
                number,
                shown,
                shown_at,
            }) => {
                if let Some(console) = &self.console {
                    console.acked(number, shown, lock_sync(&self.sync).to_host(shown_at));
                }
            }
            Ok(Message::InputReport { dev, report }) => self.input(dev, report, at),
            Ok(Message::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            }) if self.routing.devices.contains_key(&dev) => {
                let reply = Message::ReportReply {
                    dev,
                    request,
                    status,
                    report_type,
                    report,
                };
                self.routing.forward(options, dev, reply);
            }
            Ok(Message::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            }) => {
                self.report_reply(dev, request, status, report_type, &report);
            }
            Ok(Message::Pong { cookie, .. }) => self.pong(cookie, timestamp, received),
            Ok(Message::Log { level, text }) => match level {
                1 => error!("node {node}: {text}"),
                2 => warn!("node {node}: {text}"),
                3 => info!("node {node}: {text}"),
                _ => debug!("node {node}: {text}"),
            },
            Ok(Message::Error {
                code,
                frame_type,
                frame_seq,
            }) => self.refused(code, frame_type, frame_seq),
            Ok(Message::DevDropped { address, status }) => self.device_dropped(address, status),
            Ok(Message::CaptureStep {
                ago_ms,
                lost,
                kind,
                bytes,
            }) => options
                .shared
                .capture_step(node, ago_ms, lost, kind, &bytes),
            Ok(Message::Switch2Heard { call, rssi }) => {
                options.shared.switch2_heard(node, call, rssi);
            }
            Ok(Message::TvStatus { state, .. }) => Shared::tv_status(&options.shared, node, state),
            Ok(Message::Switch2WakeDone { status }) => {
                options.shared.switch2_wake_done(node, status);
            }
            Ok(Message::RadioStats(stats)) => {
                options
                    .shared
                    .model()
                    .radio_stats(node, stats, Instant::now());
            }
            Ok(Message::LinkQuality { dev, rssi }) => {
                self.routing
                    .forward(options, dev, Message::LinkQuality { dev, rssi });
                options.shared.model().link_quality(
                    node,
                    dev,
                    Message::link_quality_dbm(rssi),
                    Instant::now(),
                );
            }
            Ok(
                message @ (Message::AudioFormat(_)
                | Message::AudioVolume { .. }
                | Message::AudioStatus(_)
                | Message::AudioMic { .. }
                | Message::AudioVoice { .. }),
            ) => self.sound(message),
            Ok(
                Message::UpdateReady { .. }
                | Message::UpdateAck { .. }
                | Message::UpdateDone { .. },
            ) => {} // handled above, while an update runs
            // Either way (§4.3): a main computer checks its link's round
            // trip with it (protocol/tunnel.md §19).
            Ok(Message::Ping { cookie }) => {
                let _ = self.outputs.send(Message::Pong {
                    cookie,
                    ping_time: timestamp,
                });
            }
            Ok(other) => debug!("node {node}: ignoring {other:?}"),
            Err(e) => {
                options.shared.model().node_dropped(node);
                warn!("node {node}: bad message: {e}");
            }
        }
    }

    /// The node said what it is, as each connection begins.
    fn hello(&mut self, hello: &Hello) {
        let (node, options) = (self.node, self.options);
        let event = options.shared.model().node_hello(
            node,
            hello.firmware,
            hello.protocol_version,
            hello.max_devices,
        );
        if let Some(port) = self
            .reader
            .input_port()
            .filter(|_| hello.firmware >= INPUT_FIRMWARE)
        {
            let _ = self.outputs.send(Message::InputOffer { port });
        }
        info!(
            "node {node}: firmware {}.{}.{}, protocol {}",
            hello.firmware[0], hello.firmware[1], hello.firmware[2], hello.protocol_version
        );
        match event {
            Some(UpdateEvent::Confirming) => {
                info!("node {node}: back on the new firmware; waiting for it to confirm it");
            }
            Some(UpdateEvent::Done) => info!("node {node}: firmware update done"),
            Some(UpdateEvent::RolledBack(why)) => {
                warn!("node {node}: firmware update failed: {why}");
            }
            None => {}
        }
        self.can_get_reports = ReportRequests::supported_by(hello.firmware);
        if !self.can_get_reports {
            warn!("node {node}: firmware before 0.5 can't read reports; update it");
        }
        self.firmware = hello.firmware;
        self.can_net_setup =
            !self.wifi && !self.reader.is_program() && hello.firmware >= NET_SETUP_FIRMWARE;
        self.next_net_setup = Instant::now();
        if !self.computer && !self.reader.is_program() && hello.firmware > LAST_OPEN_SETUP_FIRMWARE
        {
            let _ = self.outputs.send(Message::SetupNetworkGet);
        }
        if !self.computer {
            options.shared.radio_hello(node, hello.firmware);
        }
    }

    /// It took this server's address and its key, or refused.
    fn net_setup_done(&self, status: u8) {
        let (node, options) = (self.node, self.options);
        if status == 0 {
            info!("node {node}: Wi-Fi link set up");
            if let (Some(keys), Some(target)) = (&options.keys, self.net_setup_target) {
                if let Err(e) = keys.remember_set_up(node, target) {
                    warn!("node {node}: can't note its Wi-Fi setup: {e}");
                }
            }
        } else {
            info!("node {node}: Wi-Fi link setup refused (status {status})");
        }
    }

    /// The keys it holds.
    fn slots(&self, link_slot: u8, slots: &[SlotInfo; 8]) {
        let (node, options) = (self.node, self.options);
        debug!(
            "node {node}: key slots {} (this link on {})",
            slot_summary(slots),
            if link_slot == SLOT_USB {
                "USB".to_owned()
            } else {
                format!("slot {link_slot}")
            }
        );
        // Clusters: the node's slots follow the cluster's.
        for change in options.shared.computers().node_slots(node, slots) {
            let _ = self.outputs.send(change);
        }
    }

    /// How a change of its Wi-Fi goes.
    fn wifi_change(&self, said: Said) {
        let (node, options) = (self.node, self.options);
        if options.shared.model().node_wifi_change(node, said) {
            let told = said.json();
            let why = told["why"].as_str().unwrap_or_default();
            match said.state {
                0 => warn!("node {node}: refused a new Wi-Fi network: {why}"),
                1 => info!("node {node}: trying a new Wi-Fi network"),
                2 => info!("node {node}: the new Wi-Fi network works; kept"),
                3 => warn!("node {node}: back on its old Wi-Fi network: {why}"),
                _ => info!("node {node}: new Wi-Fi network stored; joining"),
            }
        }
    }

    /// Its Bluetooth is on or off.
    fn bluetooth_state(&mut self, enabled: bool) {
        let (node, options) = (self.node, self.options);
        info!(
            "node {node}: Bluetooth {}",
            if enabled { "on" } else { "off" }
        );
        if let Some(set) = options.shared.bluetooth_state(node, enabled) {
            info!(
                "node {node}: turning its Bluetooth {} as the owner asked",
                if enabled { "off" } else { "on" }
            );
            let _ = self.outputs.send(set);
        }
        // A radio that's off holds no links: end them here, as if
        // each had reported DEV_DISCONNECTED (a node may not, and a
        // device left "connected" is never chosen a room again).
        if !enabled {
            self.remembering.clear();
            self.waiting.clear();
            self.allowed.clear();
            self.sounds.clear();
            self.mics.clear();
            let mut held: Vec<u8> = self
                .presenting
                .devices
                .keys()
                .chain(self.routing.devices.keys())
                .copied()
                .collect();
            held.sort_unstable();
            held.dedup();
            for dev in held {
                // 0x16: ended by this side.
                let reason = 0x16;
                info!("node {node} dev {dev}: its Bluetooth is off; disconnected");
                self.routing.note_right(options, dev, None);
                if self.routing.take(options, dev, reason).is_some() {
                    options.shared.model().device_disconnected(node, dev);
                    continue;
                }
                self.presenting
                    .disconnected(self.server, options, node, dev, reason);
                options.shared.model().device_disconnected(node, dev);
                self.forget(dev);
            }
        }
    }

    /// The networks it found.
    fn wifi_scan_result(&self, status: u8, networks: Vec<WifiNetwork>) {
        let (node, options) = (self.node, self.options);
        let found =
            options
                .shared
                .model()
                .node_scan_result(node, status, networks, SystemTime::now());
        if status == 0 {
            info!("node {node}: Wi-Fi scan found {found} network(s)");
        } else {
            info!("node {node}: Wi-Fi scan failed (status {status})");
        }
    }

    /// A device connected: held, sent to where it plays, or presented here.
    fn device_connected(&mut self, dev: DevConnected) {
        let (node, options) = (self.node, self.options);
        let dev = profile::playstation::with_ids(dev);
        if blueteeth::sound::matches(&dev) && !self.computer {
            options.shared.plays_sound(&dev.address);
        }
        // Its lights are shown its player number once it's in.
        self.shown_players.lights.remove(&dev.dev);
        self.idle.forget(dev.dev);
        self.identifying.remove(&dev.dev);
        self.remembering.remove(&dev.dev);
        self.players_epoch = None;
        self.presenting.release(self.server, options, node, dev.dev); // announced again
        self.presenting.announced.remove(&dev.dev);
        self.presenting.waking.remove(&dev.dev);
        self.presenting.touching.remove(&dev.dev);
        self.routing.take(options, dev.dev, 0x08);
        self.waiting.remove(&dev.dev);
        if !self.computer && profile::switch::gen2::is_gen2(&dev) {
            if !options.shared.switch2_known(&dev.address) {
                options.shared.switch2_refused(node, &dev.address);
                let _ = self.outputs.send(Message::DevDrop {
                    address: dev.address,
                });
                return;
            }
            options.shared.switch2_taken(&dev.address);
            let now = Instant::now();
            if let Some(pairing) = options.shared.switch2_host_pairing(node, &dev.address, now) {
                // Presented once that ended, one way or the other.
                self.remembering.insert(dev.dev, (dev, pairing));
                return;
            }
        }
        if !self.computer && options.shared.wished_elsewhere(node, &dev.address) {
            let _ = self.outputs.send(Message::DevDrop {
                address: dev.address,
            });
            return;
        }
        if !may_play(options, (node, self.cable), &dev, None) {
            debug!("node {node} dev {}: not known; held", dev.dev);
            self.waiting.insert(dev.dev, (dev, Instant::now()));
            return;
        }
        lock_joycons(&options.joycons).connected(dev.address);
        self.requests.forget(dev.dev);
        if !self.computer {
            options.shared.bond_name(dev.address, &dev.name);
            options.shared.room_connected(node, dev.address);
        }
        options.shared.bluetooth_drop_back(&dev.address);
        let choices = choices_for(options, &dev);
        let right =
            (profile::joycon_role(&dev, &choices) == Some(Role::Right)).then_some(dev.address);
        self.routing.note_right(options, dev.dev, right);
        let target = target_for(options, node, &dev, &choices);
        if target != Target::Here {
            // Kept here for its grace period: it plays elsewhere now.
            // Lent, it stays kept until it's back.
            let lent = options.shared.lent_by(&address(&dev.address)).is_some();
            let parked = (!lent)
                .then(|| lock_grace(&options.grace).take(&dev.address))
                .flatten();
            if let Some(parked) = parked {
                options
                    .shared
                    .model()
                    .device_parked(&address(&dev.address), false);
                remove_device(
                    self.server,
                    &options.attach,
                    &parked.node,
                    parked.dev,
                    &parked.device.0,
                );
            }
            self.routing
                .place(options, node, &dev, target, &self.outputs);
            self.sound_again(dev.dev);
            return;
        }
        if self
            .presenting
            .carry_on(self.server, options, node, &dev, &self.outputs, &choices)
        {
            if let (true, Some((_, converter))) =
                (self.can_get_reports, self.presenting.devices.get(&dev.dev))
            {
                for asked in reports_to_read(&dev, converter, options) {
                    let _ = self.outputs.send(self.requests.ask(asked, Instant::now()));
                }
            }
            self.sound_again(dev.dev);
            return;
        }
        if !self
            .presenting
            .present(self.server, options, node, &dev, &self.outputs, choices)
        {
            return;
        }
        self.sound_again(dev.dev); // it was held, and said so meanwhile
        let Some((_, converter)) = self.presenting.devices.get(&dev.dev) else {
            return;
        };
        let wanted = reports_to_read(&dev, converter, options);
        if self.can_get_reports {
            for asked in wanted {
                let _ = self.outputs.send(self.requests.ask(asked, Instant::now()));
            }
        } else if !wanted.is_empty() {
            warn!("node {node} dev {}: can't read its reports", dev.dev);
        }
    }

    /// A device disconnected.
    fn device_disconnected(&mut self, dev: u8, reason: u8) {
        let (node, options) = (self.node, self.options);
        self.allowed.retain(|d| d.dev != dev);
        self.sounds.remove(&dev);
        self.mics.remove(&dev);
        if let Some((held, pairing)) = self.remembering.remove(&dev) {
            warn!(
                "node {node} dev {dev}: {} went (reason 0x{reason:02x}) before it \
                         remembered the nodes (at 15/{:02x}); it does when it's back",
                address(&held.address),
                pairing.at()
            );
            options.shared.switch2_host_left(&held.address);
            return;
        }
        if self.waiting.remove(&dev).is_some() {
            info!("node {node} dev {dev}: disconnected while held (reason 0x{reason:02x})");
            return;
        }
        let name = options.shared.name_at(node, dev);
        info!("node {node} dev {dev}: {name}disconnected (reason 0x{reason:02x})");
        self.routing.note_right(options, dev, None);
        if self.routing.take(options, dev, reason).is_some() {
            options.shared.model().device_disconnected(node, dev);
            return;
        }
        self.presenting
            .disconnected(self.server, options, node, dev, reason);
        options.shared.model().device_disconnected(node, dev);
        self.forget(dev);
    }

    /// How it is with its receiver, as a Bluetooth controller.
    fn pad_status(&mut self, link: PadLink) {
        let options = self.options;
        options.shared.pad_status(self.node, link);
        // One that is made from what players hold says this itself (§23.3).
        let as_is = options.shared.config().pads.contains_key(self.node);
        if as_is || self.console.is_none() {
            let there = link == PadLink::Connected;
            self.console_status(there, false, u8::from(there));
        }
    }

    /// What the console it is plugged into does.
    fn console_status(&mut self, attached: bool, asleep: bool, asked: u8) {
        let (node, options) = (self.node, self.options);
        debug!("node {node}: console: attached {attached}, asleep {asleep}, asked for {asked:#x}");
        let console = self.console.get_or_insert_with(|| {
            let consoles = options.shared.consoles();
            // Also of a node whose firmware has only the usual ones.
            let shows = options.shared.config().console_options(node);
            consoles.set_colours(node, shows.rgb());
            consoles.set_mouse(node, self.firmware >= MOUSE_FIRMWARE);
            consoles.connect(node, self.outputs.clone(), self.reader.road())
        });
        console.is_on(attached && !asleep);
        console.asks_for(asked != 0);
    }

    /// It answered a PING: its clock, and that it is alive.
    fn pong(&mut self, cookie: u32, timestamp: u32, received: u64) {
        let (node, options) = (self.node, self.options);
        let mut sync = lock_sync(&self.sync);
        sync.pong_received(cookie, timestamp, received);
        // The session runs: a node whose entry was removed meanwhile
        // (or shows offline) is shown online again, with its link.
        let link = if self.computer {
            Link::Computer
        } else if self.wifi {
            Link::Wifi
        } else {
            Link::Usb
        };
        let mut model = options.shared.model();
        if model.node_alive(node, link) {
            warn!(
                "node {node}: its entry was missing or offline while its session runs; put right"
            );
        }
        if let Some(rtt) = sync.best_round_trip() {
            model.node_round_trip(node, rtt);
        }
        if let Some(rtt) = sync.last_round_trip() {
            model.node_check(node, Instant::now(), rtt);
        }
    }

    /// It refused a frame of ours.
    fn refused(&self, code: u8, frame_type: u8, frame_seq: u16) {
        let (node, options) = (self.node, self.options);
        warn!(
            "node {node}: refused our frame type 0x{frame_type:02x} seq {frame_seq} (error {code})"
        );
        if frame_type == kind::TV_SET && code == REPORT_REFUSED {
            options.shared.tv_refused(node);
        }
        if frame_type == kind::BLUETOOTH_SET {
            options.shared.model().node_bluetooth_refused(node);
        }
        if (kind::SCAN_START..=kind::BOND_PUSHED).contains(&frame_type)
            || frame_type == kind::NODE_SETTINGS
            || Shared::is_identity_frame(frame_type)
            || (kind::ARBITRATION..=kind::HANDOFF).contains(&frame_type)
        {
            options.shared.radio_refused(node, frame_type);
        }
    }

    /// It dropped a device as asked, or could not.
    fn device_dropped(&mut self, address: [u8; 6], status: u8) {
        let (node, options) = (self.node, self.options);
        options.shared.dev_dropped(node, &address, status);
        let routed = self
            .routing
            .devices
            .iter()
            .find(|(_, away)| away.announced.address == address)
            .map(|(dev, _)| *dev);
        if let Some(dev) = routed {
            self.routing
                .forward(options, dev, Message::DevDropped { address, status });
        }
    }

    /// Headphones are ready for sound, were made louder or quieter, are heard,
    /// or their node says how it goes: for where they play, and the window.
    fn sound(&mut self, message: Message) {
        let (node, options) = (self.node, self.options);
        let (Message::AudioFormat(AudioFormat { dev, .. })
        | Message::AudioVolume { dev, .. }
        | Message::AudioMic { dev, .. }
        | Message::AudioVoice { dev, .. }
        | Message::AudioStatus(AudioStatus { dev, .. })) = message
        else {
            return;
        };
        match message {
            Message::AudioFormat(format) => {
                self.sounds.insert(dev, format);
            }
            Message::AudioVolume { volume, .. } => {
                if let Some(format) = self.sounds.get_mut(&dev) {
                    format.volume = Some(volume);
                }
            }
            Message::AudioMic {
                state: MicState::Opening | MicState::Open,
                ..
            } => {
                self.mics.insert(dev);
            }
            Message::AudioMic { .. } => {
                self.mics.remove(&dev);
            }
            _ => {}
        }
        if !matches!(message, Message::AudioVoice { .. }) {
            options.shared.model().device_sound(node, dev, &message);
        }
        if let Some((_, Converter::Sound(card))) = self.presenting.devices.get(&dev) {
            match message {
                Message::AudioFormat(format) => card.format(format),
                Message::AudioVolume { volume, .. } => card.volume_changed(volume),
                Message::AudioMic { state, .. } => card.microphone(state),
                Message::AudioVoice {
                    number,
                    damaged,
                    data,
                    ..
                } => card.heard(number, damaged, &data),
                _ => {}
            }
            return;
        }
        self.routing.forward(options, dev, message);
    }

    /// `dev` plays somewhere else now, or as another virtual device: if it
    /// plays sound, that is told what it takes. Its node starts afresh: the
    /// packets are numbered anew.
    pub(super) fn sound_again(&mut self, dev: u8) {
        if let Some(format) = self.sounds.get(&dev).copied() {
            let _ = self.outputs.send(Message::AudioPlay {
                dev,
                playing: false,
                keep_ms: 0,
            });
            if self.mics.remove(&dev) {
                let state = MicState::Closed;
                let _ = self.outputs.send(Message::AudioMic { dev, state });
            }
            self.sound(Message::AudioFormat(format));
        }
    }

    /// The answer to a GET_REPORT, for a device here.
    fn report_reply(
        &mut self,
        dev: u8,
        request: u16,
        status: ReplyStatus,
        report_type: u8,
        report: &[u8],
    ) {
        let (node, options) = (self.node, self.options);
        let answer = if status == ReplyStatus::Ok {
            report
        } else {
            &[]
        };
        if self
            .presenting
            .receiver_answered(dev, request, report_type, answer)
        {
            return;
        }
        let Some(asked) = self.requests.answer(dev, request) else {
            debug!("node {node} dev {dev}: late or unknown REPORT_REPLY {request}");
            return;
        };
        if options.read_reports {
            info!(
                "node {node} dev {dev}: report type {report_type} ID {}: {status:?} {}",
                asked.report_id,
                hex(report)
            );
        }
        if let Some((_, converter)) = self.presenting.devices.get_mut(&dev) {
            converter.report_reply(asked.report_type, asked.report_id, status, report);
        }
    }
}
