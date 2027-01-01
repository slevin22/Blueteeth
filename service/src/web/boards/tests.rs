use super::*;
use crate::firmware::test_images::{image, image_for, table_uf2, uf2, uf2_family};
use crate::web::logs::LogRing;
use crate::web::model::Link;
use crate::web::settings::Config;

const RP2350_INFO: &str =
    "UF2 Bootloader v1.0\r\nModel: Raspberry Pi RP2350\r\nBoard-ID: RP2350\r\n";
const RP2040_INFO: &str = "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2\r\n";

fn quick() -> Timing {
    Timing {
        poll: Duration::from_millis(10),
        restart: Duration::from_secs(3),
        back: Duration::from_secs(3),
        hello: Duration::from_secs(3),
    }
}

/// A folder standing in for the PC: firmware files and boot drives.
struct Bench {
    dir: PathBuf,
    shared: Arc<Shared>,
}

impl Bench {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-flash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("build")).unwrap();
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let path = dir.join("build").join("blueteeth_m4.uf2");
        let patch = json!({"advanced": {"firmware_file": path.to_string_lossy()}});
        shared.config().patch_settings(&patch).unwrap();
        shared.boards().timing = quick();
        shared.boards().firmware_root = Some(dir.join("boards"));
        Self { dir, shared }
    }

    fn files(&self) {
        let build = self.dir.join("build");
        fs::write(
            build.join("blueteeth_m4.uf2"),
            uf2(&image("blueteeth_m4", Some("0.9.1"), 3000)),
        )
        .unwrap();
        fs::write(build.join(TABLE_FILE), table_uf2()).unwrap();
    }

    fn drive(&self, id: &str, info: &str) -> BootDrive {
        let root = self.dir.join(id);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(INFO_FILE), info).unwrap();
        let drive = probe(id, &root).unwrap();
        let mut drives = self.shared.boards().drives.clone();
        drives.push(drive.clone());
        self.shared.boards().seen(drives);
        drive
    }

    fn finished(&self) -> FlashJob {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let job = self.shared.boards().job.clone().unwrap();
            if job.finished.is_some() {
                return job;
            }
            assert!(Instant::now() < deadline, "the flash never finished");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Waits for `name` to be written in full on `root`, returns its bytes
/// and removes it with the info file (the board restarting).
fn take(root: &Path, name: &str, size: usize) -> Vec<u8> {
    let path = root.join(name);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fs::metadata(&path).is_ok_and(|m| m.len() as usize == size) {
            let bytes = fs::read(&path).unwrap();
            // The drive goes first, then the file with it (which may
            // still be open for a moment).
            fs::remove_file(root.join(INFO_FILE)).unwrap();
            while fs::remove_file(&path).is_err() {
                thread::sleep(Duration::from_millis(5));
            }
            return bytes;
        }
        assert!(Instant::now() < deadline, "{name} never arrived");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn info_files_name_the_chip() {
    assert_eq!(chip_from_info(RP2350_INFO), Some(Chip::Rp2350));
    assert_eq!(chip_from_info(RP2040_INFO), Some(Chip::Rp2040));
    assert_eq!(chip_from_info("Board-ID: NRF52840-Feather"), None);
    assert_eq!(chip_from_info(""), None);
    assert_eq!(drive_text("E"), "E:");
    assert_eq!(drive_text("RP2350"), "RP2350");
    assert!(valid_drive("E") && valid_drive("RP2350"));
    assert!(!valid_drive("") && !valid_drive("E:") && !valid_drive(".."));
}

#[test]
fn a_new_board_gets_the_table_then_the_firmware_then_says_hello() {
    let bench = Bench::new("ok");
    bench.files();
    let drive = bench.drive("E", RP2350_INFO);
    let state = bench.shared.boards().json(Instant::now());
    assert_eq!(
        state,
        json!([{"drive": "E", "board": "RP2350", "target": null, "state": "ready", "error": null, "serial": null, "version": null,
                "boards": [{"sdk": "pimoroni_pico_plus2_w_rp2350", "name": "Pimoroni Pico Plus 2 W"},
                           {"sdk": "pico2_w", "name": "Raspberry Pi Pico 2 W"}]}])
    );

    let table = table_uf2();
    let firmware = fs::read(bench.dir.join("build").join("blueteeth_m4.uf2")).unwrap();
    let board = {
        let shared = bench.shared.clone();
        let root = drive.root.clone();
        let (table_size, firmware_size) = (table.len(), firmware.len());
        thread::spawn(move || {
            let got_table = take(&root, TABLE_FILE, table_size);
            assert!(
                !root.join(FIRMWARE_FILE).exists(),
                "firmware only after the restart"
            );
            thread::sleep(Duration::from_millis(50));
            fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
            let got_firmware = take(&root, FIRMWARE_FILE, firmware_size);
            thread::sleep(Duration::from_millis(50));
            shared.model().node_found("NEW1", Link::Usb);
            shared.model().node_hello("NEW1", [0, 9, 1], 1, 5);
            (got_table, got_firmware)
        })
    };
    assert_eq!(start_flash(&bench.shared, "E"), Ok([0, 9, 1]));
    assert_eq!(start_flash(&bench.shared, "E"), Err(FlashError::Running));
    let running = bench.shared.boards().json(Instant::now());
    assert_eq!(
        running.as_array().unwrap().len(),
        1,
        "the drive isn't listed twice"
    );
    assert_eq!(running[0]["version"], "0.9.1");

    let job = bench.finished();
    assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
    assert_eq!(job.serial.as_deref(), Some("NEW1"));
    let (got_table, got_firmware) = board.join().unwrap();
    assert_eq!(got_table, table);
    assert_eq!(got_firmware, firmware);
    bench.shared.boards().seen(Vec::new()); // as the watcher finds it gone
    let state = bench.shared.boards().json(Instant::now());
    assert_eq!(state[0]["state"], "done");
    assert_eq!(state[0]["serial"], "NEW1");
    assert!(
        bench
            .shared
            .boards()
            .json(Instant::now() + KEEP_RESULT * 2)
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["state"] != "done"),
        "dropped after a while"
    );
}

#[test]
fn a_board_that_doesnt_restart_gets_no_firmware() {
    let bench = Bench::new("stuck");
    bench.files();
    let drive = bench.drive("F", RP2350_INFO);
    start_flash(&bench.shared, "F").unwrap();
    let job = bench.finished();
    assert_eq!(job.step, FlashStep::Failed);
    assert!(job
        .error
        .unwrap()
        .contains("didn't restart after taking the partition table"));
    assert!(!drive.root.join(FIRMWARE_FILE).exists());
    let state = bench.shared.boards().json(Instant::now());
    assert_eq!(
        state[0]["state"], "ready",
        "still in boot mode, can try again"
    );
    assert!(state[0]["error"]
        .as_str()
        .unwrap()
        .contains("didn't restart"));
}

#[test]
fn a_board_back_in_boot_mode_after_its_trial_fails() {
    let bench = Bench::new("trial");
    bench.files();
    let drive = bench.drive("G", RP2350_INFO);
    let root = drive.root.clone();
    let board = thread::spawn(move || {
        take(&root, TABLE_FILE, table_uf2().len());
        fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
        let size = fs::metadata(root.parent().unwrap().join("build/blueteeth_m4.uf2"))
            .unwrap()
            .len() as usize;
        take(&root, FIRMWARE_FILE, size);
        thread::sleep(Duration::from_millis(100));
        fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
    });
    start_flash(&bench.shared, "G").unwrap();
    let job = bench.finished();
    board.join().unwrap();
    assert_eq!(job.step, FlashStep::Failed);
    assert!(job.error.unwrap().contains("trial window"));
}

/// Writes `board`'s build under the bench's firmware root.
fn board_files(bench: &Bench, folder: &str, firmware: &[u8], table: bool) {
    let dir = bench.dir.join("boards").join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(FIRMWARE_FILE), firmware).unwrap();
    if table {
        fs::write(dir.join(TABLE_FILE), table_uf2()).unwrap();
    }
}

#[test]
fn a_pico_w_gets_its_firmware_and_no_partition_table() {
    let bench = Bench::new("picow");
    let firmware = uf2_family(
        &image_for("blueteeth_m4", Some("0.11.16"), Some("pico_w"), 2000),
        RP2040,
    );
    board_files(&bench, "pico_w", &firmware, false);
    let drive = bench.drive("J", RP2040_INFO);
    let board = {
        let shared = bench.shared.clone();
        let root = drive.root.clone();
        let size = firmware.len();
        thread::spawn(move || {
            let got = take(&root, FIRMWARE_FILE, size);
            assert!(!root.join(TABLE_FILE).exists());
            thread::sleep(Duration::from_millis(50));
            shared.model().node_found("PICOW", Link::Usb);
            shared.model().node_hello("PICOW", [0, 11, 16], 1, 8);
            got
        })
    };
    assert_eq!(start_flash(&bench.shared, "J"), Ok([0, 11, 16]));
    assert_eq!(
        bench.shared.boards().json(Instant::now())[0]["target"],
        "pico_w"
    );
    let job = bench.finished();
    assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
    assert_eq!(board.join().unwrap(), firmware);
}

#[test]
fn a_pico_2_w_is_flashed_with_its_own_build_when_asked() {
    let bench = Bench::new("pico2w");
    bench.files(); // the Pimoroni's, from the setting
    let pico2 = uf2(&image_for(
        "blueteeth_m4",
        Some("0.11.16"),
        Some("pico2_w"),
        2500,
    ));
    board_files(&bench, "pico2_w", &pico2, true);
    let drive = bench.drive("K", RP2350_INFO);
    let board = {
        let shared = bench.shared.clone();
        let root = drive.root.clone();
        let (table_size, firmware_size) = (table_uf2().len(), pico2.len());
        thread::spawn(move || {
            take(&root, TABLE_FILE, table_size);
            thread::sleep(Duration::from_millis(50));
            fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
            let got = take(&root, FIRMWARE_FILE, firmware_size);
            thread::sleep(Duration::from_millis(50));
            shared.model().node_found("P2W", Link::Usb);
            shared.model().node_hello("P2W", [0, 11, 16], 1, 8);
            got
        })
    };
    assert_eq!(
        start_flash_request(&bench.shared, "K", br#"{"board": "pico2_w"}"#),
        Ok([0, 11, 16])
    );
    let job = bench.finished();
    assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
    assert_eq!(board.join().unwrap(), pico2);

    // A Pimoroni build where the Pico 2 W's should be is refused.
    board_files(
        &bench,
        "pico2_w",
        &fs::read(bench.dir.join("build/blueteeth_m4.uf2")).unwrap(),
        true,
    );
    bench.shared.boards().job = None;
    assert!(matches!(
        start_flash_request(&bench.shared, "K", br#"{"board": "pico2_w"}"#),
        Err(FlashError::NoFirmware(e)) if e.contains("built for a Pimoroni Pico Plus 2 W, not a Raspberry Pi Pico 2 W")
    ));
}

#[test]
fn nodes_are_updated_with_their_boards_firmware() {
    let bench = Bench::new("nodeboards");
    bench.files(); // the Pimoroni's 0.9.1
    let pico2 = uf2(&image_for(
        "blueteeth_m4",
        Some("0.11.16"),
        Some("pico2_w"),
        100,
    ));
    board_files(&bench, "pico2_w", &pico2, true);
    let shared = &bench.shared;
    for serial in ["PIM", "P2W", "PW", "OLD"] {
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, [0, 11, 16], 1, 8);
    }
    shared.node_board("PIM", 1, "pimoroni_pico_plus2_w_rp2350".into());
    shared.node_board("P2W", 1, "pico2_w".into());
    shared.node_board("PW", 0, "pico_w".into());
    let mut state = json!({"nodes": [
        {"serial": "PIM", "board": {"sdk": "pimoroni_pico_plus2_w_rp2350"}},
        {"serial": "P2W", "board": {"sdk": "pico2_w"}},
        {"serial": "PW", "board": {"sdk": "pico_w"}},
        {"serial": "OLD", "board": null},
    ]});
    Shared::decorate_boards(&mut state, &shared.files());
    let available: Vec<&Value> = (0..4)
        .map(|i| &state["nodes"][i]["firmware_available"])
        .collect();
    assert_eq!(
        available,
        [
            &json!("0.9.1"),
            &json!("0.11.16"),
            &Value::Null,
            &json!("0.9.1")
        ]
    );
    assert_eq!(
        shared
            .firmware_for(firmware::board("pico2_w").unwrap())
            .unwrap()
            .board
            .as_deref(),
        Some("pico2_w")
    );
    // The Pico W takes none over the link; it says why.
    assert!(matches!(
        shared.start_update("PW", false),
        Err(super::super::NodeUpdateError::BoardNoUpdates(why)) if why.contains("BOOTSEL")
    ));
    let model = shared.model();
    let listed = model.state_json(&Config::default(), &json!({}), Instant::now());
    let pw = listed["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["serial"] == "PW")
        .unwrap();
    assert_eq!(pw["board"]["name"], "Raspberry Pi Pico W");
    assert_eq!(pw["board"]["updates"], false);
    assert!(pw["board"]["why"].as_str().unwrap().contains("USB"));
}

#[test]
fn nothing_starts_without_a_good_board_and_files() {
    let bench = Bench::new("refused");
    assert_eq!(
        start_flash(&bench.shared, "H"),
        Err(FlashError::NoBoard("H:".into()))
    );
    let pico1 = bench.drive("H", RP2040_INFO);
    let listed = bench.shared.boards().json(Instant::now());
    assert_eq!(listed[0]["state"], "ready");
    assert_eq!(
        listed[0]["boards"],
        json!([{"sdk": "pico_w", "name": "Raspberry Pi Pico W"}])
    );
    // A Pico W needs its own build.
    assert!(matches!(
        start_flash(&bench.shared, "H"),
        Err(FlashError::NoFirmware(e)) if e.starts_with("no file at")
    ));
    assert_eq!(
        start_flash_request(&bench.shared, "H", br#"{"board": "pico2_w"}"#),
        Err(FlashError::WrongChip(
            "H:".into(),
            "RP2040",
            "Raspberry Pi Pico 2 W"
        ))
    );
    assert_eq!(
        start_flash_request(&bench.shared, "H", br#"{"board": "pico"}"#),
        Err(FlashError::UnknownBoard("pico".into()))
    );
    let drive = bench.drive("I", RP2350_INFO);
    assert!(matches!(
        start_flash(&bench.shared, "I"),
        Err(FlashError::NoFirmware(e)) if e.starts_with("no file at")
    ));
    let build = bench.dir.join("build");
    fs::write(
        build.join("blueteeth_m4.uf2"),
        uf2(&image("blink", Some("1.0.0"), 0)),
    )
    .unwrap();
    assert!(matches!(
        start_flash(&bench.shared, "I"),
        Err(FlashError::NoFirmware(_))
    ));
    fs::write(
        build.join("blueteeth_m4.uf2"),
        uf2(&image("blueteeth_m4", Some("0.9.1"), 0)),
    )
    .unwrap();
    assert!(matches!(
        start_flash(&bench.shared, "I"),
        Err(FlashError::NoTable(_))
    ));
    fs::write(
        build.join(TABLE_FILE),
        uf2(&image("blueteeth_m4", Some("0.9.1"), 0)),
    )
    .unwrap();
    assert!(matches!(
        start_flash(&bench.shared, "I"),
        Err(FlashError::NoTable(_))
    ));
    assert!(bench.shared.boards().job.is_none());
    for root in [&pico1.root, &drive.root] {
        let names: Vec<_> = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from(INFO_FILE)],
            "nothing written"
        );
    }
}

#[test]
fn the_flashed_board_is_on_usb_and_rather_one_that_wasnt_there() {
    let bench = Bench::new("newnode");
    let shared = &bench.shared;
    let hello = |serial: &str, link: Link| {
        shared.model().node_found(serial, link);
        shared.model().node_hello(serial, [0, 11, 16], 1, 8);
    };
    hello("HERE", Link::Usb);
    let before = nodes_on_usb(shared, None);
    let since = Instant::now();
    hello("AIR", Link::Wifi);
    assert_eq!(new_node(shared, since, &before), None);
    hello("HERE", Link::Usb);
    hello("NEW", Link::Usb);
    assert_eq!(new_node(shared, since, &before).as_deref(), Some("NEW"));
}
