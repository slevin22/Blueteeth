//! Node firmware images for updates over the tunnel (docs/ota.md §3, §5).
//!
//! The build's `.uf2` is turned into the binary a node writes to its other
//! partition: the blocks of family `rp2350-arm-s` (others, such as the
//! `absolute` block picotool may put first, are skipped), in address order,
//! gaps filled with 0xFF. A Pico W (RP2040) image has blocks of family
//! `rp2040` instead: it is read the same way, to check it before it's
//! copied onto a board's USB drive, but never sent as an update.
//!
//! [`BOARDS`] lists the boards Blueteeth builds for (docs/boards.md), and the
//! image's binary info names the board it was built for (`pico_board`).
//!
//! The version and the check that it's a Blueteeth image come from the image's
//! own binary info (what `picotool info` shows): the program name must
//! start with `blueteeth` and the program version string (set in
//! `firmware/CMakeLists.txt` with `pico_set_program_version`) must be
//! `major.minor.patch`. Nothing beside the `.uf2` is needed, so the file can
//! be copied anywhere on its own.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use thiserror::Error;

// =============================================================================
// Constants
// =============================================================================

/// UF2 block size.
const BLOCK: usize = 512;

/// A node image's program name starts with one of these (`blueteeth_m4`):
/// `roambt` and `roamba` are the names images had before the renames
/// (docs/rename.md), such as 0.11.16 on the nodes, still taken.
const PROGRAM_NAME_PREFIXES: [&str; 3] = ["blueteeth", "roambt", "roamba"];
/// First magic word.
const MAGIC_START0: u32 = 0x0A32_4655;
/// Second magic word.
const MAGIC_START1: u32 = 0x9E5D_5157;
/// Last word of a block.
const MAGIC_END: u32 = 0x0AB1_6F30;
/// Flag: not for the main flash.
const FLAG_NOT_MAIN_FLASH: u32 = 0x0000_0001;
/// Flag: the family ID field is set.
const FLAG_FAMILY: u32 = 0x0000_2000;
/// Most data bytes in one block.
const MAX_BLOCK_DATA: usize = 476;

/// The UF2 family of RP2350 Arm Secure images.
pub const RP2350_ARM_S: u32 = 0xE48B_FF59;

/// The UF2 family of RP2040 images (Pico W).
pub const RP2040: u32 = 0xE48B_FF56;
/// The ESP32's UF2 family number, used here only to tell its images (ESP-IDF
/// app `.bin` files, not UF2) from the Picos'.
pub const ESP32: u32 = 0x1C5F_21B0;

/// The UF2 family `absolute`: written at its own flash address, whatever
/// the partitions (the partition table's family).
pub const ABSOLUTE: u32 = 0xE48B_FF57;

/// Largest partition-table `.uf2` taken (the table fits one 4 KB sector).
pub const MAX_TABLE_FILE: usize = 8 * BLOCK;

/// Largest image: one app partition (docs/ota.md §1).
pub const MAX_IMAGE: usize = 4 * 1024 * 1024;

/// Largest `.uf2` read (twice the image, plus room for other families).
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Binary info header markers (pico-sdk `binary_info/defs.h`).
const BI_MARKER_START: u32 = 0x7188_EBF2;
const BI_MARKER_END: u32 = 0xE71A_A390;
/// Where the header is looked for: the start of the image.
const BI_SEARCH: usize = 4096;
/// Entry type: an ID and a string.
const BI_TYPE_ID_AND_STRING: u16 = 6;
/// Raspberry Pi's tag, `RP`.
const BI_TAG_RP: u16 = 0x5052;
const BI_ID_PROGRAM_NAME: u32 = 0x0203_1C86;
const BI_ID_PROGRAM_VERSION: u32 = 0x11A9_BC3A;
const BI_ID_PICO_BOARD: u32 = 0xB63C_FFBB;
/// Longest binary info string read.
const BI_MAX_STRING: usize = 256;

// =============================================================================
// Types
// =============================================================================

/// A firmware image, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareImage {
    /// The bytes for the node's partition.
    pub data: Vec<u8>,
    /// Their SHA-256.
    pub sha256: [u8; 32],
    /// The version, major/minor/patch.
    pub version: [u8; 3],
    /// The program name from its binary info, such as `blueteeth_m4`.
    pub name: String,
    /// The board it was built for (`pico_board` in its binary info, the
    /// SDK's name such as `pico2_w`), if it says.
    pub board: Option<String>,
    /// Its UF2 family: [`RP2350_ARM_S`], [`RP2040`] or [`ESP32`].
    pub family: u32,
}

/// A board Blueteeth builds for (docs/boards.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Board {
    /// The Pico SDK's name (`PICO_BOARD`), as the node's `NODE_BOARD` and
    /// the image's binary info give it.
    pub sdk: &'static str,
    /// As the window shows it.
    pub name: &'static str,
    /// The firmware build's folder (the CMake preset, or the ESP-IDF build
    /// folder), and the installed copy's: `firmware/<folder>/<file>`.
    pub folder: &'static str,
    /// The image in that folder: `blueteeth_m4.uf2` on a Pico, the app `.bin`
    /// on an ESP32.
    pub file: &'static str,
    /// The chip's UF2 family.
    pub family: u32,
    /// Whether it takes updates over the tunnel (A/B partitions and trial
    /// boot: RP2350 only).
    pub updates: bool,
    /// Whether its first flash writes a partition table first.
    pub partition_table: bool,
}

/// The boards Blueteeth builds for; the first is the day-to-day one, and what
/// a node that doesn't say (before firmware 0.11.16) is taken to be.
pub const BOARDS: [Board; 4] = [
    Board {
        sdk: "pimoroni_pico_plus2_w_rp2350",
        name: "Pimoroni Pico Plus 2 W",
        folder: "pimoroni",
        file: "blueteeth_m4.uf2",
        family: RP2350_ARM_S,
        updates: true,
        partition_table: true,
    },
    Board {
        sdk: "pico2_w",
        name: "Raspberry Pi Pico 2 W",
        folder: "pico2_w",
        file: "blueteeth_m4.uf2",
        family: RP2350_ARM_S,
        updates: true,
        partition_table: true,
    },
    Board {
        sdk: "pico_w",
        name: "Raspberry Pi Pico W",
        folder: "pico_w",
        file: "blueteeth_m4.uf2",
        family: RP2040,
        updates: false,
        partition_table: false,
    },
    // ESP32 boards (docs/esp32.md): flashed over their USB-serial port, then
    // updated over the tunnel into ESP-IDF's second app slot.
    Board {
        sdk: "esp32_atom_u",
        name: "M5Stack ATOM U (ESP32)",
        folder: "esp32_atom_u",
        file: "roambt_esp32_atom_u.bin",
        family: ESP32,
        updates: true,
        partition_table: false,
    },
];

/// The board name a software node reports (`firmware/pc`: a PC's own
/// Bluetooth adapter run by a Blueteeth program).
pub const SOFTWARE_BOARD: &str = "pc";

/// How a software node is updated.
pub const SOFTWARE_UPDATES_WHY: &str = "A software node comes with Blueteeth: installing a \
    newer Blueteeth on its PC updates it.";

/// Why a board takes no updates over the tunnel, for the window.
pub const NO_UPDATES_WHY: &str = "The Pico W (RP2040) has no room for a second firmware \
    and can't try one before keeping it, so it's updated by USB only: hold BOOTSEL, plug it \
    into this PC and press Flash Blueteeth on the Firmware page. Its pairings and settings stay.";

/// The board with this SDK name.
#[must_use]
pub fn board(sdk: &str) -> Option<&'static Board> {
    BOARDS.iter().find(|b| b.sdk == sdk)
}

/// The day-to-day board (the Pimoroni Pico Plus 2 W).
#[must_use]
pub fn default_board() -> &'static Board {
    &BOARDS[0]
}

/// Why a `.uf2` can't be sent as an update.
#[derive(Debug, Error)]
pub enum FirmwareError {
    /// The file couldn't be read.
    #[error("can't read {path}: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// It isn't a UF2 file, or one of its blocks is damaged.
    #[error("not a valid UF2 file: {0}")]
    NotUf2(&'static str),
    /// No block is for the RP2350 (Arm Secure) or the RP2040.
    #[error("no rp2350-arm-s or rp2040 image in the file")]
    NoImage,
    /// Two blocks are for the same address.
    #[error("two blocks for address 0x{0:08x}")]
    Overlap(u32),
    /// The image is larger than a partition.
    #[error("the image spans {0} bytes, more than a 4 MB partition")]
    TooBig(u64),
    /// The image has no binary info, or no Blueteeth program name in it.
    #[error("not a Blueteeth node image")]
    NotBlueteeth,
    /// The image has no `major.minor.patch` program version.
    #[error("the image has no firmware version in its binary info")]
    NoVersion,
    /// It isn't a partition-table `.uf2` (a few `absolute` blocks).
    #[error("not a partition table")]
    NotPartitionTable,
    /// An ESP32 `.bin` that isn't an ESP-IDF app image.
    #[error("not an ESP32 app image")]
    NotEspImage,
}

// =============================================================================
// Public API
// =============================================================================

impl FirmwareImage {
    /// The version as text, `0.9.0`.
    #[must_use]
    pub fn version_text(&self) -> String {
        version_text(self.version)
    }

    /// The board it was built for: the one its binary info names, or the
    /// day-to-day one if it names none. `None` for a board Blueteeth doesn't
    /// know.
    #[must_use]
    pub fn built_for(&self) -> Option<&'static Board> {
        match &self.board {
            Some(sdk) => board(sdk),
            None => Some(default_board()),
        }
    }

    /// The image's size, bytes (at most [`MAX_IMAGE`], so it fits a `u32`).
    #[must_use]
    pub fn size(&self) -> u32 {
        u32::try_from(self.data.len()).unwrap_or(u32::MAX)
    }
}

/// An ESP-IDF app image's first byte.
const ESP_IMAGE_MAGIC: u8 = 0xE9;
/// Where an ESP-IDF app image's `esp_app_desc_t` is: after the 24-byte image
/// header and the first segment's 8-byte header.
const ESP_APP_DESC: usize = 0x20;
/// `esp_app_desc_t`'s magic word.
const ESP_APP_DESC_MAGIC: u32 = 0xABCD_5432;
/// Largest ESP32 app image: its app slot (firmware/esp32/partitions.csv).
pub const MAX_ESP_IMAGE: usize = 0x1E_0000;

/// An ESP-IDF app image (`roambt_esp32_<board>.bin`), checked to be a Blueteeth
/// node image: its app description gives the version (`PROJECT_VER`) and
/// the board (`roambt_esp32_<board>`). The node writes the whole file to its
/// other app slot.
///
/// # Errors
/// [`FirmwareError`] if it isn't one, or is larger than an app slot.
pub fn image_from_esp_bin(bytes: Vec<u8>) -> Result<FirmwareImage, FirmwareError> {
    if bytes.len() > MAX_ESP_IMAGE {
        return Err(FirmwareError::TooBig(bytes.len() as u64));
    }
    let text = |at: usize| -> Option<String> {
        let field = bytes.get(at..at + 32)?;
        let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
        std::str::from_utf8(&field[..end]).ok().map(str::to_owned)
    };
    let magic = bytes
        .get(ESP_APP_DESC..ESP_APP_DESC + 4)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes);
    if bytes.first() != Some(&ESP_IMAGE_MAGIC) || magic != Some(ESP_APP_DESC_MAGIC) {
        return Err(FirmwareError::NotEspImage);
    }
    // version[32] at +16, project_name[32] at +48.
    let name = text(ESP_APP_DESC + 48).ok_or(FirmwareError::NotEspImage)?;
    let board = name
        .strip_prefix("roambt_")
        .filter(|b| b.starts_with("esp32_"))
        .ok_or(FirmwareError::NotBlueteeth)?
        .to_owned();
    let version = text(ESP_APP_DESC + 16)
        .as_deref()
        .and_then(parse_version)
        .ok_or(FirmwareError::NoVersion)?;
    let sha256 = Sha256::digest(&bytes).into();
    Ok(FirmwareImage {
        data: bytes,
        sha256,
        version,
        name,
        board: Some(board),
        family: ESP32,
    })
}

/// `major.minor.patch` as text.
#[must_use]
pub fn version_text(version: [u8; 3]) -> String {
    format!("{}.{}.{}", version[0], version[1], version[2])
}

/// Reads and checks the `.uf2` at `path`.
///
/// # Errors
/// [`FirmwareError`] if it can't be read or isn't a Blueteeth node image.
pub fn load(path: &Path) -> Result<FirmwareImage, FirmwareError> {
    let read_error = |source| FirmwareError::Read {
        path: path.to_owned(),
        source,
    };
    let size = fs::metadata(path).map_err(read_error)?.len();
    if size > MAX_FILE {
        return Err(FirmwareError::TooBig(size));
    }
    let bytes = fs::read(path).map_err(read_error)?;
    if bytes.first() == Some(&ESP_IMAGE_MAGIC) {
        image_from_esp_bin(bytes)
    } else {
        image_from_uf2(&bytes)
    }
}

/// The image in a `.uf2` file's bytes, checked to be a Blueteeth node image.
///
/// # Errors
/// [`FirmwareError`] if it isn't.
pub fn image_from_uf2(bytes: &[u8]) -> Result<FirmwareImage, FirmwareError> {
    let (base, data, family) = binary_from_uf2_family(bytes)?;
    let info = BinaryInfo::find(&data, base).ok_or(FirmwareError::NotBlueteeth)?;
    let name = info
        .string(BI_ID_PROGRAM_NAME)
        .filter(|n| PROGRAM_NAME_PREFIXES.iter().any(|p| n.starts_with(p)))
        .ok_or(FirmwareError::NotBlueteeth)?;
    let version = info
        .string(BI_ID_PROGRAM_VERSION)
        .and_then(|v| parse_version(&v))
        .ok_or(FirmwareError::NoVersion)?;
    let board = info.string(BI_ID_PICO_BOARD);
    let sha256: [u8; 32] = Sha256::digest(&data).into();
    Ok(FirmwareImage {
        data,
        sha256,
        version,
        name,
        board,
        family,
    })
}

/// The `rp2350-arm-s` blocks of a `.uf2` as one binary: its lowest address
/// and its bytes, gaps filled with 0xFF.
///
/// # Errors
/// [`FirmwareError`] if the file is damaged, has no such blocks, has two
/// blocks for one address, or spans more than [`MAX_IMAGE`].
pub fn binary_from_uf2(bytes: &[u8]) -> Result<(u32, Vec<u8>), FirmwareError> {
    binary_from_family(bytes, RP2350_ARM_S)
}

/// As [`binary_from_uf2`], or the `rp2040` blocks if there are no
/// `rp2350-arm-s` ones; with the family taken.
///
/// # Errors
/// As [`binary_from_uf2`].
pub fn binary_from_uf2_family(bytes: &[u8]) -> Result<(u32, Vec<u8>, u32), FirmwareError> {
    match binary_from_family(bytes, RP2350_ARM_S) {
        Err(FirmwareError::NoImage) => {
            binary_from_family(bytes, RP2040).map(|(base, data)| (base, data, RP2040))
        }
        other => other.map(|(base, data)| (base, data, RP2350_ARM_S)),
    }
}

fn binary_from_family(bytes: &[u8], family: u32) -> Result<(u32, Vec<u8>), FirmwareError> {
    if bytes.is_empty() || bytes.len() % BLOCK != 0 {
        return Err(FirmwareError::NotUf2(
            "its size isn't a whole number of blocks",
        ));
    }
    let mut blocks: Vec<(u32, &[u8])> = Vec::new();
    for block in bytes.chunks_exact(BLOCK) {
        if word(block, 0) != MAGIC_START0
            || word(block, 4) != MAGIC_START1
            || word(block, BLOCK - 4) != MAGIC_END
        {
            return Err(FirmwareError::NotUf2("a block has the wrong magic numbers"));
        }
        let flags = word(block, 8);
        if flags & FLAG_NOT_MAIN_FLASH != 0 || flags & FLAG_FAMILY == 0 || word(block, 28) != family
        {
            continue;
        }
        let size = word(block, 16) as usize;
        if size > MAX_BLOCK_DATA {
            return Err(FirmwareError::NotUf2("a block holds more than 476 bytes"));
        }
        blocks.push((word(block, 12), &block[32..32 + size]));
    }
    blocks.sort_by_key(|(address, _)| *address);
    let base = blocks.first().ok_or(FirmwareError::NoImage)?.0;
    let mut end = u64::from(base);
    for (address, data) in &blocks {
        let address = u64::from(*address);
        if address < end {
            return Err(FirmwareError::Overlap(u32::try_from(address).unwrap_or(0)));
        }
        end = address + data.len() as u64;
    }
    let span = end - u64::from(base);
    if span > MAX_IMAGE as u64 {
        return Err(FirmwareError::TooBig(span));
    }
    let mut image = vec![0xFF; usize::try_from(span).unwrap_or(MAX_IMAGE)];
    for (address, data) in blocks {
        let at = (address - base) as usize;
        image[at..at + data.len()].copy_from_slice(data);
    }
    Ok((base, image))
}

/// Checks that a `.uf2` is a partition table as `picotool partition
/// create` writes it (docs/ota.md §1, §6): a few whole blocks, all of family
/// `absolute`, for the first 4 KB of flash.
///
/// # Errors
/// [`FirmwareError`] if it's damaged or something else.
pub fn check_partition_table_uf2(bytes: &[u8]) -> Result<(), FirmwareError> {
    if bytes.is_empty() || bytes.len() % BLOCK != 0 {
        return Err(FirmwareError::NotUf2(
            "its size isn't a whole number of blocks",
        ));
    }
    if bytes.len() > MAX_TABLE_FILE {
        return Err(FirmwareError::NotPartitionTable);
    }
    for block in bytes.chunks_exact(BLOCK) {
        if word(block, 0) != MAGIC_START0
            || word(block, 4) != MAGIC_START1
            || word(block, BLOCK - 4) != MAGIC_END
        {
            return Err(FirmwareError::NotUf2("a block has the wrong magic numbers"));
        }
        let address = word(block, 12);
        let in_first_sector = (0x1000_0000..0x1000_1000).contains(&address);
        if word(block, 8) & FLAG_FAMILY == 0 || word(block, 28) != ABSOLUTE || !in_first_sector {
            return Err(FirmwareError::NotPartitionTable);
        }
    }
    Ok(())
}

/// `major.minor.patch`, each 0 to 255.
#[must_use]
pub fn parse_version(text: &str) -> Option<[u8; 3]> {
    let mut parts = text.trim().split('.').map(|p| p.parse::<u8>().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

// =============================================================================
// Helpers
// =============================================================================

/// A little-endian word at `at` (0 past the end).
fn word(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

/// A little-endian half-word at `at` (0 past the end).
fn half(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..at + 2)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u16::from_le_bytes)
}

/// An image's binary info: the entries' table and the address mapping.
struct BinaryInfo<'a> {
    image: &'a [u8],
    base: u32,
    /// The entries' pointers, as image offsets of the table.
    entries: (usize, usize),
    /// Where data copied to RAM at start-up is stored in the image:
    /// (source, runtime start, runtime end).
    mapping: Vec<(u32, u32, u32)>,
}

impl<'a> BinaryInfo<'a> {
    /// Finds the header in the image's first 4 KB.
    fn find(image: &'a [u8], base: u32) -> Option<Self> {
        let search = image.len().min(BI_SEARCH);
        let at = (0..search.saturating_sub(16)).step_by(4).find(|&at| {
            word(image, at) == BI_MARKER_START && word(image, at + 16) == BI_MARKER_END
        })?;
        let mut info = Self {
            image,
            base,
            entries: (0, 0),
            mapping: Vec::new(),
        };
        let start = info.offset(word(image, at + 4))?;
        let end = info.offset(word(image, at + 8))?;
        if end < start {
            return None;
        }
        info.entries = (start, end);
        if let Some(mut table) = info.offset(word(image, at + 12)) {
            // Ends with a 0 source; bounded so a bad table can't run on.
            for _ in 0..64 {
                let source = word(image, table);
                if source == 0 {
                    break;
                }
                info.mapping
                    .push((source, word(image, table + 4), word(image, table + 8)));
                table += 12;
            }
        }
        Some(info)
    }

    /// The image offset of a flash address.
    fn offset(&self, address: u32) -> Option<usize> {
        let offset = address.checked_sub(self.base)? as usize;
        (offset < self.image.len()).then_some(offset)
    }

    /// The image offset of a runtime address (in flash, or copied to RAM).
    fn locate(&self, address: u32) -> Option<usize> {
        self.offset(address).or_else(|| {
            let (source, start, _) = self
                .mapping
                .iter()
                .find(|(_, start, end)| (*start..*end).contains(&address))?;
            self.offset(source.checked_add(address - start)?)
        })
    }

    /// The string of the first `RP` id-and-string entry with this ID.
    fn string(&self, id: u32) -> Option<String> {
        let (start, end) = self.entries;
        (start..end).step_by(4).find_map(|at| {
            let entry = self.locate(word(self.image, at))?;
            let matches = half(self.image, entry) == BI_TYPE_ID_AND_STRING
                && half(self.image, entry + 2) == BI_TAG_RP
                && word(self.image, entry + 4) == id;
            if !matches {
                return None;
            }
            let text = self.locate(word(self.image, entry + 8))?;
            let bytes = &self.image[text..self.image.len().min(text + BI_MAX_STRING)];
            let length = bytes.iter().position(|&b| b == 0)?;
            String::from_utf8(bytes[..length].to_vec()).ok()
        })
    }
}

/// Firmware images for tests, here and in the parts built on this one.
#[cfg(any(test, feature = "testing"))]
pub mod test_images {
    use super::*;

    /// Where the image goes.
    pub const BASE: u32 = 0x1000_0000;

    /// An image with binary info naming it `name`, version `version`, then
    /// `extra` bytes of filler, as the firmware build lays it out.
    #[must_use]
    pub fn image(name: &str, version: Option<&str>, extra: usize) -> Vec<u8> {
        image_for(name, version, None, extra)
    }

    /// As [`image`], naming the board it was built for too.
    #[must_use]
    pub fn image_for(
        name: &str,
        version: Option<&str>,
        board: Option<&str>,
        extra: usize,
    ) -> Vec<u8> {
        let mut image = vec![0u8; 0x400];
        // Header at 0x40: entries at 0x100..0x108, mapping table at 0x180.
        let put = |image: &mut Vec<u8>, at: usize, value: u32| {
            image[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(&mut image, 0x40, BI_MARKER_START);
        put(&mut image, 0x44, BASE + 0x100);
        put(&mut image, 0x48, BASE + 0x108);
        put(&mut image, 0x4C, BASE + 0x180);
        put(&mut image, 0x50, BI_MARKER_END);
        // The name's entry is in RAM at run time (as data copied there).
        put(&mut image, 0x100, 0x2000_0010);
        put(&mut image, 0x104, BASE + 0x220);
        put(&mut image, 0x180, BASE + 0x200);
        put(&mut image, 0x184, 0x2000_0000);
        put(&mut image, 0x188, 0x2000_0040);
        // Name entry, stored at 0x210 (runtime 0x2000_0010).
        image[0x210..0x212].copy_from_slice(&BI_TYPE_ID_AND_STRING.to_le_bytes());
        image[0x212..0x214].copy_from_slice(&BI_TAG_RP.to_le_bytes());
        put(&mut image, 0x214, BI_ID_PROGRAM_NAME);
        put(&mut image, 0x218, BASE + 0x300);
        // Version entry, in flash.
        image[0x220..0x222].copy_from_slice(&BI_TYPE_ID_AND_STRING.to_le_bytes());
        image[0x222..0x224].copy_from_slice(&BI_TAG_RP.to_le_bytes());
        let version_id = if version.is_some() {
            BI_ID_PROGRAM_VERSION
        } else {
            0x1234_5678
        };
        put(&mut image, 0x224, version_id);
        put(&mut image, 0x228, BASE + 0x340);
        image[0x300..0x300 + name.len()].copy_from_slice(name.as_bytes());
        if let Some(version) = version {
            image[0x340..0x340 + version.len()].copy_from_slice(version.as_bytes());
        }
        if let Some(board) = board {
            // A third entry, in flash.
            put(&mut image, 0x48, BASE + 0x10C);
            put(&mut image, 0x108, BASE + 0x230);
            image[0x230..0x232].copy_from_slice(&BI_TYPE_ID_AND_STRING.to_le_bytes());
            image[0x232..0x234].copy_from_slice(&BI_TAG_RP.to_le_bytes());
            put(&mut image, 0x234, BI_ID_PICO_BOARD);
            put(&mut image, 0x238, BASE + 0x380);
            image[0x380..0x380 + board.len()].copy_from_slice(board.as_bytes());
        }
        image.extend((0..extra).map(|i| (i % 251) as u8));
        image
    }

    /// One block of a `.uf2`.
    #[must_use]
    pub fn block(address: u32, data: &[u8], family: u32, flags: u32) -> Vec<u8> {
        let mut block = vec![0u8; BLOCK];
        let words = [
            MAGIC_START0,
            MAGIC_START1,
            flags,
            address,
            data.len() as u32,
            0,
            0,
            family,
        ];
        for (i, w) in words.iter().enumerate() {
            block[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        block[32..32 + data.len()].copy_from_slice(data);
        block[BLOCK - 4..].copy_from_slice(&MAGIC_END.to_le_bytes());
        block
    }

    /// A `.uf2` of `image` at [`BASE`] in 256-byte blocks, shuffled, with
    /// an `absolute` family block first, as picotool writes them.
    #[must_use]
    pub fn uf2(image: &[u8]) -> Vec<u8> {
        uf2_family(image, RP2350_ARM_S)
    }

    /// As [`uf2`], with blocks of `family`.
    #[must_use]
    pub fn uf2_family(image: &[u8], family: u32) -> Vec<u8> {
        let mut out = block(0x1000_0000, &[0xEE; 256], 0xE48B_FF57, FLAG_FAMILY);
        let mut chunks: Vec<(usize, &[u8])> = image.chunks(256).enumerate().collect();
        chunks.reverse();
        for (i, chunk) in chunks {
            out.extend(block(BASE + (i * 256) as u32, chunk, family, FLAG_FAMILY));
        }
        out
    }

    /// A partition table as picotool writes it: one `absolute` block at
    /// the start of flash.
    #[must_use]
    pub fn table_uf2() -> Vec<u8> {
        block(0x1000_0000, &[0xD3; 256], ABSOLUTE, FLAG_FAMILY)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::test_images::*;
    use super::*;

    #[test]
    fn images_name_their_board_and_rp2040_ones_are_read_too() {
        let pico2 = image_for("blueteeth_m4", Some("0.11.16"), Some("pico2_w"), 500);
        let firmware = image_from_uf2(&uf2(&pico2)).unwrap();
        assert_eq!(firmware.board.as_deref(), Some("pico2_w"));
        assert_eq!(firmware.family, RP2350_ARM_S);
        assert_eq!(firmware.built_for().unwrap().name, "Raspberry Pi Pico 2 W");

        let pico = image_for("blueteeth_m4", Some("0.11.16"), Some("pico_w"), 500);
        let firmware = image_from_uf2(&uf2_family(&pico, RP2040)).unwrap();
        assert_eq!(firmware.family, RP2040);
        assert!(!firmware.built_for().unwrap().updates);
        // Never as an update: that takes rp2350-arm-s blocks only.
        assert!(matches!(
            binary_from_uf2(&uf2_family(&pico, RP2040)),
            Err(FirmwareError::NoImage)
        ));

        // No board named: the day-to-day one. An unknown one: none.
        let old = image_from_uf2(&uf2(&image("blueteeth_m4", Some("0.11.15"), 10))).unwrap();
        assert_eq!(old.built_for(), Some(default_board()));
        let other = image_for("blueteeth_m4", Some("0.11.16"), Some("tiny2350"), 10);
        assert_eq!(image_from_uf2(&uf2(&other)).unwrap().built_for(), None);
    }

    #[test]
    fn boards_are_listed_once_each() {
        for (i, b) in BOARDS.iter().enumerate() {
            assert_eq!(board(b.sdk), Some(&BOARDS[i]));
            // The Pico W (RP2040) is the one board with no second slot.
            assert_eq!(b.updates, b.family != RP2040);
            assert_eq!(b.partition_table, b.family == RP2350_ARM_S);
        }
        assert_eq!(default_board().folder, "pimoroni");
        assert_eq!(board("pico"), None);
    }

    #[test]
    fn a_uf2_becomes_its_image_with_version_and_hash() {
        let original = image("blueteeth_m4", Some("0.9.1"), 1000);
        let firmware = image_from_uf2(&uf2(&original)).unwrap();
        assert_eq!(firmware.data, original);
        assert_eq!(firmware.version, [0, 9, 1]);
        assert_eq!(firmware.version_text(), "0.9.1");
        assert_eq!(firmware.name, "blueteeth_m4");
        assert_eq!(firmware.size() as usize, original.len());
        let hash: [u8; 32] = Sha256::digest(&original).into();
        assert_eq!(firmware.sha256, hash);
    }

    #[test]
    fn gaps_are_filled_and_bad_files_refused() {
        let mut file = block(BASE, &[1; 256], RP2350_ARM_S, FLAG_FAMILY);
        file.extend(block(BASE + 512, &[2; 100], RP2350_ARM_S, FLAG_FAMILY));
        file.extend(block(0, &[3; 256], RP2350_ARM_S, FLAG_FAMILY | 1)); // not flash
        file.extend(block(BASE + 4096, &[4; 256], 0xE48B_FF57, FLAG_FAMILY));
        let (base, data) = binary_from_uf2(&file).unwrap();
        assert_eq!(base, BASE);
        assert_eq!(data.len(), 612);
        assert!(data[..256].iter().all(|&b| b == 1));
        assert!(data[256..512].iter().all(|&b| b == 0xFF));
        assert!(data[512..].iter().all(|&b| b == 2));

        assert!(matches!(
            binary_from_uf2(&file[..100]),
            Err(FirmwareError::NotUf2(_))
        ));
        let mut damaged = file.clone();
        damaged[511] ^= 1;
        assert!(matches!(
            binary_from_uf2(&damaged),
            Err(FirmwareError::NotUf2(_))
        ));
        let other = block(BASE, &[1; 256], 0xE48B_FF57, FLAG_FAMILY);
        assert!(matches!(
            binary_from_uf2(&other),
            Err(FirmwareError::NoImage)
        ));
        let mut twice = block(BASE, &[1; 256], RP2350_ARM_S, FLAG_FAMILY);
        twice.extend(block(BASE + 128, &[1; 256], RP2350_ARM_S, FLAG_FAMILY));
        assert!(matches!(
            binary_from_uf2(&twice),
            Err(FirmwareError::Overlap(_))
        ));
        let mut huge = block(BASE, &[1; 256], RP2350_ARM_S, FLAG_FAMILY);
        huge.extend(block(
            BASE + 0x40_0000,
            &[1; 256],
            RP2350_ARM_S,
            FLAG_FAMILY,
        ));
        assert!(matches!(
            binary_from_uf2(&huge),
            Err(FirmwareError::TooBig(_))
        ));
    }

    #[test]
    fn only_blueteeth_images_with_a_version_are_taken() {
        let other = uf2(&image("blink", Some("1.0.0"), 0));
        assert!(matches!(
            image_from_uf2(&other),
            Err(FirmwareError::NotBlueteeth)
        ));
        // An image from before the rename (0.11.16 and earlier).
        let old = image_from_uf2(&uf2(&image("roamba_m4", Some("0.11.16"), 0))).unwrap();
        assert_eq!(old.name, "roamba_m4");
        let newer = image_from_uf2(&uf2(&image("roambt_m4", Some("0.11.36"), 0))).unwrap();
        assert_eq!(newer.name, "roambt_m4");
        let unversioned = uf2(&image("blueteeth_m4", None, 0));
        assert!(matches!(
            image_from_uf2(&unversioned),
            Err(FirmwareError::NoVersion)
        ));
        let bad = uf2(&image("blueteeth_m4", Some("0.9"), 0));
        assert!(matches!(
            image_from_uf2(&bad),
            Err(FirmwareError::NoVersion)
        ));
        let plain = uf2(&[0x55; 2048]);
        assert!(matches!(
            image_from_uf2(&plain),
            Err(FirmwareError::NotBlueteeth)
        ));
        assert_eq!(parse_version(" 1.2.3 "), Some([1, 2, 3]));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1.256.0"), None);
    }

    #[test]
    fn partition_tables_are_recognised() {
        check_partition_table_uf2(&table_uf2()).unwrap();
        assert!(matches!(
            check_partition_table_uf2(&[]),
            Err(FirmwareError::NotUf2(_))
        ));
        let mut damaged = table_uf2();
        damaged[0] ^= 1;
        assert!(matches!(
            check_partition_table_uf2(&damaged),
            Err(FirmwareError::NotUf2(_))
        ));
        let firmware = uf2(&image("blueteeth_m4", Some("0.9.1"), 0));
        assert!(matches!(
            check_partition_table_uf2(&firmware),
            Err(FirmwareError::NotPartitionTable)
        ));
        let elsewhere = block(0x10FF_FF00, &[0xEF; 256], ABSOLUTE, FLAG_FAMILY);
        assert!(matches!(
            check_partition_table_uf2(&elsewhere),
            Err(FirmwareError::NotPartitionTable)
        ));
    }

    /// The real build, when there is one: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs the firmware build"]
    fn the_firmware_build_parses() {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .unwrap();
        let path = PathBuf::from(home).join(".cache/blueteeth/firmware/pimoroni/blueteeth_m4.uf2");
        let table = std::fs::read(path.with_file_name("blueteeth_pt.uf2")).unwrap();
        check_partition_table_uf2(&table).unwrap();
        let firmware = load(&path).unwrap();
        println!(
            "{} {} {} bytes",
            firmware.name,
            firmware.version_text(),
            firmware.data.len()
        );
        // The release boards' builds, where they exist, name their board.
        for board in &BOARDS {
            let path = PathBuf::from(
                std::env::var_os("USERPROFILE")
                    .or_else(|| std::env::var_os("HOME"))
                    .unwrap(),
            )
            .join(".cache/blueteeth/firmware")
            .join(board.folder)
            .join("blueteeth_m4.uf2");
            if path.is_file() {
                let image = load(&path).unwrap();
                assert_eq!(image.built_for(), Some(board), "{}", path.display());
                assert_eq!(image.family, board.family);
                println!(
                    "{}: {} {} bytes",
                    board.sdk,
                    image.version_text(),
                    image.data.len()
                );
            }
        }
    }

    /// An ESP-IDF app image with this app description.
    fn esp_image(version: &str, project: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x200];
        bytes[0] = ESP_IMAGE_MAGIC;
        bytes[ESP_APP_DESC..ESP_APP_DESC + 4].copy_from_slice(&ESP_APP_DESC_MAGIC.to_le_bytes());
        bytes[ESP_APP_DESC + 16..ESP_APP_DESC + 16 + version.len()]
            .copy_from_slice(version.as_bytes());
        bytes[ESP_APP_DESC + 48..ESP_APP_DESC + 48 + project.len()]
            .copy_from_slice(project.as_bytes());
        bytes
    }

    #[test]
    fn esp32_app_images() {
        let image = image_from_esp_bin(esp_image("0.11.26", "roambt_esp32_atom_u")).unwrap();
        assert_eq!(image.version, [0, 11, 26]);
        assert_eq!(image.name, "roambt_esp32_atom_u");
        assert_eq!(image.board.as_deref(), Some("esp32_atom_u"));
        assert_eq!(image.family, ESP32);
        assert_eq!(
            image.built_for().map(|b| b.file),
            Some("roambt_esp32_atom_u.bin")
        );
        assert_eq!(image.sha256, <[u8; 32]>::from(Sha256::digest(&image.data)));
        // Not Blueteeth's, no version, not an app image, too big: refused.
        assert!(matches!(
            image_from_esp_bin(esp_image("0.11.26", "hello_world")),
            Err(FirmwareError::NotBlueteeth)
        ));
        assert!(matches!(
            image_from_esp_bin(esp_image("v5.5", "roambt_esp32_atom_u")),
            Err(FirmwareError::NoVersion)
        ));
        let mut plain = esp_image("0.11.26", "roambt_esp32_atom_u");
        plain[ESP_APP_DESC] = 0;
        assert!(matches!(
            image_from_esp_bin(plain),
            Err(FirmwareError::NotEspImage)
        ));
        assert!(matches!(
            image_from_esp_bin(vec![ESP_IMAGE_MAGIC; MAX_ESP_IMAGE + 1]),
            Err(FirmwareError::TooBig(_))
        ));
    }
}
