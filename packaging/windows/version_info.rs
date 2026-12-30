// What Windows shows of a program under Properties, Details (a VERSIONINFO
// resource): its name, version, publisher and licence. Without one, Windows and
// antivirus programs have nothing to know an unsigned program by.
//
// Included by service/build.rs and tray/build.rs. It writes the compiled form
// (.res) itself, which the linker takes, so that no resource compiler has to be
// found. Formats: "VS_VERSIONINFO" and "RESOURCEHEADER" in Microsoft's docs.

/// Pads `out` to a multiple of four bytes.
fn pad(out: &mut Vec<u8>) {
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// A block of the resource: its length, its value's, whether that is text, its
/// key, the value and the blocks in it.
fn block(key: &str, value: &[u8], text: bool, inner: &[Vec<u8>]) -> Vec<u8> {
    // A text's length is counted in characters, other values' in bytes.
    let value_length = if text { value.len() / 2 } else { value.len() };
    let mut out = vec![0, 0];
    out.extend((value_length as u16).to_le_bytes());
    out.extend(u16::from(text).to_le_bytes());
    out.extend(utf16(key));
    pad(&mut out);
    out.extend(value);
    for part in inner {
        pad(&mut out);
        out.extend(part);
    }
    let length = (out.len() as u16).to_le_bytes();
    out[..2].copy_from_slice(&length);
    out
}

/// The .res file for `program`, described as `description`, of `version`
/// (`MAJOR.MINOR.PATCH`, or `MAJOR.MINOR.PATCH-dev.N`: N is the fourth number).
fn version_resource(program: &str, description: &str, version: &str) -> Vec<u8> {
    let number = |at: usize| -> u32 {
        let part = version.split('.').nth(at);
        let part = part.and_then(|p| p.split('-').next());
        part.and_then(|p| p.parse().ok()).unwrap_or(0)
    };
    let (high, low) = (number(0) << 16 | number(1), number(2) << 16 | number(3));
    let fixed: Vec<u8> = [
        0xFEEF_04BD, // signature
        0x0001_0000, // structure version
        high, low, // file version
        high, low, // product version
        0x3F, 0, // flags: none set
        0x0004_0004, // for Windows NT, 32-bit API
        1, 0, // a program
        0, 0, // no date
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "Blueteeth"),
        ("FileDescription", description),
        ("FileVersion", version),
        ("InternalName", program),
        ("LegalCopyright", "GPL-3.0; see LICENSE.txt"),
        ("OriginalFilename", &format!("{program}.exe")),
        ("ProductName", "Blueteeth"),
        ("ProductVersion", version),
        ("Comments", "https://github.com/slevin22/Blueteeth"),
    ]
    .iter()
    .map(|(key, value)| block(key, &utf16(value), true, &[]))
    .collect();
    // US English, Unicode.
    let table = block("040904B0", &[], true, &strings);
    let translation = block("Translation", &[0x09, 0x04, 0xB0, 0x04], false, &[]);
    let data = block(
        "VS_VERSION_INFO",
        &fixed,
        false,
        &[
            block("StringFileInfo", &[], true, &[table]),
            block("VarFileInfo", &[], true, &[translation]),
        ],
    );

    let header = |size: usize, kind: u16, name: u16, flags: u16, language: u16| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((size as u32).to_le_bytes());
        out.extend(32u32.to_le_bytes());
        for word in [0xFFFF, kind, 0xFFFF, name, 0, 0, flags, language, 0, 0, 0, 0] {
            out.extend(word.to_le_bytes());
        }
        out
    };
    // Every .res file starts with an empty entry.
    let mut out = header(0, 0, 0, 0, 0);
    out.extend(header(data.len(), 16, 1, 0x30, 0x0409));
    out.extend(data);
    pad(&mut out);
    out
}

/// Gives the package's programs their details, `(program, description)` each,
/// when building for Windows with Microsoft's linker.
fn describe_programs(programs: &[(&str, &str)]) {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../packaging/windows/version_info.rs");
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    for (program, description) in programs {
        let file = std::path::Path::new(&var("OUT_DIR")).join(format!("{program}.res"));
        let resource = version_resource(program, description, &var("CARGO_PKG_VERSION"));
        if let Err(e) = std::fs::write(&file, resource) {
            println!("cargo:warning=no version details for {program}: {e}");
            continue;
        }
        println!("cargo:rustc-link-arg-bin={program}={}", file.display());
    }
}
