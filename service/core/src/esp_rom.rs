//! Flashing an ESP32 board through its ROM's serial loader (docs/esp32.md),
//! the ESP32's counterpart of a Pico's BOOTSEL drive: the first install of
//! Blueteeth on a board, or a board whose firmware no longer runs. Updates of a
//! running node go over the tunnel instead ([`crate::ota`]).
//!
//! The protocol is the one Espressif's `esptool` speaks to the ROM (no
//! flasher stub): commands and answers in SLIP frames, at 115200 baud, since
//! some boards' USB-serial path (the ATOM U's) is unreliable faster.
//!
//! 1. Reset into the loader with DTR and RTS (the usual auto-reset circuit:
//!    RTS holds EN, DTR holds IO0), then `SYNC` until the ROM answers.
//! 2. Check the chip is an original ESP32 (the only one with Bluetooth
//!    Classic, which controllers need).
//! 3. `SPI_ATTACH` (with the flash's pins from the eFuses: an
//!    ESP32-PICO-D4's aren't the usual ones), `SPI_SET_PARAMS` (4 MB), then
//!    for each file:
//!    `FLASH_BEGIN` (erases), `FLASH_DATA` in 1 KB blocks, and
//!    `SPI_FLASH_MD5` of the region, compared with the file's.
//! 4. Reset with RTS: the board starts Blueteeth.
//!
//! The files and their offsets come from the ESP-IDF build's
//! `flasher_args.json`: bootloader, partition table, update data and the
//! app. The NVS partition (pairings, identity, settings, Wi-Fi) is not
//! written, so it survives.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path};
use std::thread;
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, SerialPort};
use thiserror::Error;

/// The baud rate used: the ROM's own start rate.
pub const BAUD: u32 = 115_200;
/// Flash size the boards have (docs/esp32.md: 4 MB or more).
const FLASH_SIZE: u32 = 4 * 1024 * 1024;
/// Bytes per `FLASH_DATA` (the ROM's block size).
const BLOCK: usize = 0x400;
/// Largest file taken.
const MAX_FILE: u64 = 2 * 1024 * 1024;
/// The register holding a chip-specific magic value, and the original
/// ESP32's.
const CHIP_MAGIC_REG: u32 = 0x4000_1000;
const ESP32_MAGIC: u32 = 0x00F0_1D83;
/// eFuse words that say which pins the flash is on, when it isn't on the
/// usual ones (the ESP32-PICO-D4's built-in flash, as on the ATOM U).
const EFUSE_BLK0_RDATA3: u32 = 0x3FF5_A00C;
const EFUSE_BLK0_RDATA5: u32 = 0x3FF5_A014;

// Commands (esptool's names).
const FLASH_BEGIN: u8 = 0x02;
const FLASH_DATA: u8 = 0x03;
const FLASH_END: u8 = 0x04;
const SYNC: u8 = 0x08;
const READ_REG: u8 = 0x0A;
const SPI_SET_PARAMS: u8 = 0x0B;
const SPI_ATTACH: u8 = 0x0D;
const SPI_FLASH_MD5: u8 = 0x13;

/// The checksum's starting value for `FLASH_DATA`.
const CHECKSUM_SEED: u8 = 0xEF;

/// Why flashing failed.
#[derive(Debug, Error)]
pub enum EspFlashError {
    /// The port couldn't be opened or used.
    #[error("serial port: {0}")]
    Port(#[from] serialport::Error),
    /// Reading or writing the port failed.
    #[error("serial port: {0}")]
    Io(#[from] io::Error),
    /// The firmware files couldn't be read, or aren't right.
    #[error("firmware files: {0}")]
    Files(String),
    /// The ROM loader never answered `SYNC`.
    #[error(
        "the board didn't answer. Check it's an ESP32 board on this port; if it has a BOOT \
         button, hold it while pressing RESET, then try again"
    )]
    NoLoader,
    /// It's another chip (an ESP32-S3, C3 …): no Bluetooth Classic.
    #[error(
        "this is not an original ESP32 (chip ID 0x{0:08x}); other ESP32 models can't run Blueteeth"
    )]
    WrongChip(u32),
    /// The ROM refused a command.
    #[error("the board refused {what} (error 0x{code:02x})")]
    Refused {
        /// The command.
        what: &'static str,
        /// The ROM's error code.
        code: u8,
    },
    /// The ROM didn't answer a command in time.
    #[error("the board didn't answer {0}")]
    NoAnswer(&'static str),
    /// The flash's MD5 after writing isn't the file's.
    #[error("the written {0} didn't read back the same")]
    Verify(String),
}

/// One file to write, at its flash offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashFile {
    /// Offset in flash.
    pub offset: u32,
    /// File name, for messages (`bootloader/bootloader.bin`).
    pub name: String,
    /// Its bytes.
    pub data: Vec<u8>,
}

/// Progress through a flash: bytes written of the total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Bytes written so far.
    pub done: u64,
    /// Bytes to write in all.
    pub total: u64,
}

// =============================================================================
// Public API
// =============================================================================

/// Reads the files an ESP-IDF build folder flashes, from its
/// `flasher_args.json` (`flash_files`: offset → path in the folder).
///
/// # Errors
/// [`EspFlashError::Files`] if it's missing or names a file outside the
/// folder, an offset past 4 MB, or a file too large.
pub fn load_build(folder: &Path) -> Result<Vec<FlashFile>, EspFlashError> {
    let args = folder.join("flasher_args.json");
    let text = fs::read_to_string(&args)
        .map_err(|e| EspFlashError::Files(format!("{}: {e}", args.display())))?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| EspFlashError::Files(format!("{}: {e}", args.display())))?;
    let files = json["flash_files"]
        .as_object()
        .ok_or_else(|| EspFlashError::Files("flasher_args.json lists no files".into()))?;
    let mut out = Vec::new();
    for (offset, name) in files {
        let bad = |why: &str| EspFlashError::Files(format!("{name} at {offset}: {why}"));
        let offset = offset
            .strip_prefix("0x")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .filter(|&o| o < FLASH_SIZE && o % 0x1000 == 0)
            .ok_or_else(|| bad("not a flash offset"))?;
        let name = name.as_str().ok_or_else(|| bad("not a file name"))?;
        let relative = Path::new(name);
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(bad("outside the build folder"));
        }
        let path = folder.join(relative);
        let size = fs::metadata(&path).map_err(|e| bad(&e.to_string()))?.len();
        if size > MAX_FILE || u64::from(offset) + size > u64::from(FLASH_SIZE) {
            return Err(bad("too large"));
        }
        let data = fs::read(&path).map_err(|e| bad(&e.to_string()))?;
        out.push(FlashFile {
            offset,
            name: name.to_owned(),
            data,
        });
    }
    out.sort_by_key(|f| f.offset);
    if out
        .windows(2)
        .any(|w| w[0].offset + w[0].data.len() as u32 > w[1].offset)
    {
        return Err(EspFlashError::Files("two files overlap".into()));
    }
    if out.is_empty() {
        return Err(EspFlashError::Files(
            "flasher_args.json lists no files".into(),
        ));
    }
    Ok(out)
}

/// Flashes `files` to the ESP32 on `port`, calling `progress` as blocks are
/// written, then restarts it.
///
/// # Errors
/// [`EspFlashError`] says why; the board may then hold a partial image, and
/// flashing again fixes it.
pub fn flash(
    port: &str,
    files: &[FlashFile],
    mut progress: impl FnMut(Progress),
) -> Result<(), EspFlashError> {
    let serial = serialport::new(port, BAUD)
        .timeout(Duration::from_millis(50))
        .dtr_on_open(false)
        .open()?;
    let mut loader = Loader { port: serial };
    loader.connect()?;
    let magic = loader.read_reg(CHIP_MAGIC_REG)?;
    if magic != ESP32_MAGIC {
        return Err(EspFlashError::WrongChip(magic));
    }
    // The flash's pins, from the eFuses (0: the usual ones), as esptool does.
    let pins = spi_attach_arg(
        loader.read_reg(EFUSE_BLK0_RDATA5)?,
        loader.read_reg(EFUSE_BLK0_RDATA3)?,
    );
    let mut attach = pins.to_le_bytes().to_vec();
    attach.extend_from_slice(&[0; 4]);
    loader.command(SPI_ATTACH, &attach, 0, Duration::from_secs(3), "SPI_ATTACH")?;
    let mut params = Vec::new();
    for value in [0, FLASH_SIZE, 0x1_0000, 0x1000, 0x100, 0xFFFF] {
        params.extend_from_slice(&value.to_le_bytes());
    }
    loader.command(
        SPI_SET_PARAMS,
        &params,
        0,
        Duration::from_secs(3),
        "SPI_SET_PARAMS",
    )?;

    let total = files.iter().map(|f| f.data.len() as u64).sum();
    let mut done = 0;
    progress(Progress { done, total });
    for file in files {
        loader.write_file(file, |written| {
            progress(Progress {
                done: done + written,
                total,
            });
        })?;
        done += file.data.len() as u64;
        let theirs = loader.flash_md5(file.offset, file.data.len())?;
        if theirs != md5_hex(&file.data) {
            return Err(EspFlashError::Verify(file.name.clone()));
        }
    }
    // Stay in the loader (1), then restart from the pins.
    loader.command(
        FLASH_END,
        &1u32.to_le_bytes(),
        0,
        Duration::from_secs(3),
        "FLASH_END",
    )?;
    loader.hard_reset()?;
    Ok(())
}

// =============================================================================
// The loader
// =============================================================================

struct Loader {
    port: Box<dyn SerialPort>,
}

impl Loader {
    /// Resets into the ROM loader and syncs, a few times over.
    fn connect(&mut self) -> Result<(), EspFlashError> {
        let mut sync = vec![0x07, 0x07, 0x12, 0x20];
        sync.extend_from_slice(&[0x55; 32]);
        for _ in 0..5 {
            self.reset_to_loader()?;
            for _ in 0..5 {
                if self
                    .command(SYNC, &sync, 0, Duration::from_millis(200), "SYNC")
                    .is_ok()
                {
                    // It answers each SYNC several times: let those pass.
                    thread::sleep(Duration::from_millis(100));
                    self.port.clear(ClearBuffer::Input)?;
                    return Ok(());
                }
            }
        }
        Err(EspFlashError::NoLoader)
    }

    /// RTS holds EN (reset), DTR holds IO0 (boot mode): reset with IO0 low.
    fn reset_to_loader(&mut self) -> Result<(), EspFlashError> {
        self.port.write_data_terminal_ready(false)?;
        self.port.write_request_to_send(true)?;
        thread::sleep(Duration::from_millis(100));
        self.port.write_data_terminal_ready(true)?;
        self.port.write_request_to_send(false)?;
        thread::sleep(Duration::from_millis(50));
        self.port.write_data_terminal_ready(false)?;
        thread::sleep(Duration::from_millis(50));
        self.port.clear(ClearBuffer::Input)?;
        Ok(())
    }

    fn hard_reset(&mut self) -> Result<(), EspFlashError> {
        self.port.write_data_terminal_ready(false)?;
        self.port.write_request_to_send(true)?;
        thread::sleep(Duration::from_millis(100));
        self.port.write_request_to_send(false)?;
        Ok(())
    }

    fn read_reg(&mut self, address: u32) -> Result<u32, EspFlashError> {
        let (value, _) = self.command(
            READ_REG,
            &address.to_le_bytes(),
            0,
            Duration::from_secs(3),
            "READ_REG",
        )?;
        Ok(value)
    }

    fn write_file(
        &mut self,
        file: &FlashFile,
        mut written: impl FnMut(u64),
    ) -> Result<(), EspFlashError> {
        let blocks = file.data.len().div_ceil(BLOCK);
        let erase = u32::try_from(blocks * BLOCK).unwrap_or(u32::MAX);
        let mut begin = Vec::new();
        for value in [erase, blocks as u32, BLOCK as u32, file.offset] {
            begin.extend_from_slice(&value.to_le_bytes());
        }
        // Erasing takes up to about 30 s a megabyte.
        let erase_time =
            Duration::from_secs(3) + Duration::from_millis(u64::from(erase) * 30 / 1024);
        self.command(FLASH_BEGIN, &begin, 0, erase_time, "FLASH_BEGIN")?;
        for (seq, chunk) in file.data.chunks(BLOCK).enumerate() {
            let mut block = chunk.to_vec();
            block.resize(BLOCK, 0xFF);
            let checksum = block.iter().fold(CHECKSUM_SEED, |a, &b| a ^ b);
            let mut data = Vec::with_capacity(16 + BLOCK);
            for value in [BLOCK as u32, seq as u32, 0, 0] {
                data.extend_from_slice(&value.to_le_bytes());
            }
            data.extend_from_slice(&block);
            // A block the ROM didn't take is sent again, once.
            let first = self.command(
                FLASH_DATA,
                &data,
                checksum,
                Duration::from_secs(3),
                "FLASH_DATA",
            );
            if first.is_err() {
                self.command(
                    FLASH_DATA,
                    &data,
                    checksum,
                    Duration::from_secs(3),
                    "FLASH_DATA",
                )?;
            }
            written(((seq + 1) * BLOCK).min(file.data.len()) as u64);
        }
        Ok(())
    }

    /// The MD5 of a flash region, as the ROM gives it (32 hex digits).
    fn flash_md5(&mut self, offset: u32, size: usize) -> Result<String, EspFlashError> {
        let mut data = Vec::new();
        for value in [offset, size as u32, 0, 0] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        // About 8 s a megabyte.
        let time = Duration::from_secs(3) + Duration::from_millis(size as u64 * 8 / 1024);
        let (_, body) = self.command(SPI_FLASH_MD5, &data, 0, time, "SPI_FLASH_MD5")?;
        let digits = body
            .get(..32)
            .ok_or(EspFlashError::NoAnswer("SPI_FLASH_MD5"))?;
        Ok(String::from_utf8_lossy(digits).to_ascii_lowercase())
    }

    /// Sends a command and waits for its answer: the answer's value and its
    /// data without the status bytes.
    fn command(
        &mut self,
        op: u8,
        data: &[u8],
        checksum: u8,
        timeout: Duration,
        what: &'static str,
    ) -> Result<(u32, Vec<u8>), EspFlashError> {
        let mut packet = vec![0x00, op];
        packet.extend_from_slice(&(data.len() as u16).to_le_bytes());
        packet.extend_from_slice(&u32::from(checksum).to_le_bytes());
        packet.extend_from_slice(data);
        self.port.write_all(&slip_encode(&packet))?;
        self.port.flush()?;
        let deadline = Instant::now() + timeout;
        loop {
            let Some(frame) = self.read_frame(deadline)? else {
                return Err(EspFlashError::NoAnswer(what));
            };
            log::debug!("esp rom: {what} answer {frame:02x?}");
            if let Some(answer) = parse_answer(&frame, op) {
                return match answer {
                    Ok(answer) => Ok(answer),
                    Err(code) => Err(EspFlashError::Refused { what, code }),
                };
            }
            // Another command's answer (a SYNC's repeats): keep reading.
        }
    }

    /// The next SLIP frame, or `None` at the deadline.
    fn read_frame(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>, EspFlashError> {
        let mut frame = Vec::new();
        let mut started = false;
        let mut escaped = false;
        let mut byte = [0u8; 1];
        while Instant::now() < deadline {
            match self.port.read(&mut byte) {
                Ok(0) => continue,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
                Err(e) => return Err(e.into()),
            }
            let b = byte[0];
            if !started {
                started = b == 0xC0;
                continue;
            }
            match (b, escaped) {
                (0xC0, _) if frame.is_empty() => {} // back-to-back ends
                (0xC0, _) => return Ok(Some(frame)),
                (0xDB, false) => escaped = true,
                (0xDC, true) => {
                    frame.push(0xC0);
                    escaped = false;
                }
                (0xDD, true) => {
                    frame.push(0xDB);
                    escaped = false;
                }
                (other, _) => {
                    frame.push(other);
                    escaped = false;
                }
            }
        }
        Ok(None)
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// `SPI_ATTACH`'s argument from the eFuse words: the flash's CLK, Q, D, CS
/// and HD pins (5 bits each in the eFuses) as 6-bit fields, or 0 when the
/// eFuses name none (the usual pins).
fn spi_attach_arg(rdata5: u32, rdata3: u32) -> u32 {
    let clk = rdata5 & 0x1F;
    let q = (rdata5 >> 5) & 0x1F;
    let d = (rdata5 >> 10) & 0x1F;
    let cs = (rdata5 >> 15) & 0x1F;
    let hd = (rdata3 >> 4) & 0x1F;
    if [clk, q, d, cs, hd].iter().all(|&p| p == 0) {
        return 0;
    }
    clk | q << 6 | d << 12 | cs << 18 | hd << 24
}

/// A packet in a SLIP frame.
fn slip_encode(packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(packet.len() + 8);
    out.push(0xC0);
    for &b in packet {
        match b {
            0xC0 => out.extend_from_slice(&[0xDB, 0xDC]),
            0xDB => out.extend_from_slice(&[0xDB, 0xDD]),
            _ => out.push(b),
        }
    }
    out.push(0xC0);
    out
}

/// An answer to `op`: `Some(Ok((value, data)))`, `Some(Err(code))` if it
/// failed, `None` if it's not an answer to `op`. The ESP32 ROM ends the data
/// with 4 status bytes: status (0 = done), error code, 2 reserved.
fn parse_answer(frame: &[u8], op: u8) -> Option<Result<(u32, Vec<u8>), u8>> {
    if frame.len() < 8 || frame[0] != 0x01 || frame[1] != op {
        return None;
    }
    let size = usize::from(u16::from_le_bytes([frame[2], frame[3]]));
    let value = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let data = frame.get(8..8 + size)?;
    let split = data.len().checked_sub(4)?;
    let (body, status) = data.split_at(split);
    if status[0] != 0 {
        return Some(Err(status[1]));
    }
    Some(Ok((value, body.to_vec())))
}

/// MD5 (RFC 1321) as 32 lowercase hex digits: what `SPI_FLASH_MD5` answers.
/// Only for checking a write, never for security.
#[must_use]
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| (f64::from(i + 1).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let mut message = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_le_bytes());
    let mut h: [u32; 4] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    for chunk in message.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(k[i])
                .wrapping_add(m[g])
                .rotate_left(S[i]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(rotated);
        }
        h = [
            h[0].wrapping_add(a),
            h[1].wrapping_add(b),
            h[2].wrapping_add(c),
            h[3].wrapping_add(d),
        ];
    }
    let mut out = String::with_capacity(32);
    for word in h {
        for byte in word.to_le_bytes() {
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_rfc_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn the_flash_pins_come_from_the_efuses() {
        // The ATOM U's ESP32-PICO-D4, as esptool reads and sends them.
        assert_eq!(spi_attach_arg(0x0008_2226, 0x0000_AAB0), 0x0B40_8446);
        // A module on the usual pins.
        assert_eq!(spi_attach_arg(0, 0x0000_A000), 0);
    }

    #[test]
    fn slip_escapes_its_markers() {
        assert_eq!(
            slip_encode(&[1, 0xC0, 2, 0xDB]),
            [0xC0, 1, 0xDB, 0xDC, 2, 0xDB, 0xDD, 0xC0]
        );
    }

    #[test]
    fn answers_are_matched_and_checked() {
        // READ_REG's answer: value, then 4 status bytes.
        let ok = [0x01, READ_REG, 4, 0, 0x83, 0x1D, 0xF0, 0x00, 0, 0, 0, 0];
        assert_eq!(parse_answer(&ok, READ_REG), Some(Ok((ESP32_MAGIC, vec![]))));
        assert_eq!(parse_answer(&ok, SYNC), None, "another command's");
        let failed = [0x01, FLASH_BEGIN, 4, 0, 0, 0, 0, 0, 1, 0x05, 0, 0];
        assert_eq!(parse_answer(&failed, FLASH_BEGIN), Some(Err(0x05)));
        assert_eq!(parse_answer(&[0x01, SYNC, 4, 0], SYNC), None, "cut short");
    }

    #[test]
    fn a_build_folder_is_read_from_its_flasher_args() {
        let dir = std::env::temp_dir().join(format!("blueteeth-esp-rom-{}", std::process::id()));
        fs::create_dir_all(dir.join("bootloader")).unwrap();
        fs::write(dir.join("bootloader/bootloader.bin"), [1; 10]).unwrap();
        fs::write(dir.join("app.bin"), [2; 20]).unwrap();
        let args = |files: &str| {
            fs::write(
                dir.join("flasher_args.json"),
                format!("{{\"flash_files\": {{{files}}}}}"),
            )
            .unwrap()
        };
        args(r#""0x20000": "app.bin", "0x1000": "bootloader/bootloader.bin""#);
        let files = load_build(&dir).unwrap();
        assert_eq!(
            files
                .iter()
                .map(|f| (f.offset, f.data.len()))
                .collect::<Vec<_>>(),
            [(0x1000, 10), (0x20000, 20)]
        );
        // Outside the folder, odd offsets, past 4 MB: refused.
        args(r#""0x1000": "../app.bin""#);
        assert!(load_build(&dir).is_err());
        args(r#""0x1001": "app.bin""#);
        assert!(load_build(&dir).is_err());
        args(r#""0x400000": "app.bin""#);
        assert!(load_build(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
