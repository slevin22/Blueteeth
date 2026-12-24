//! Gives the Windows program its version details.

include!("../packaging/windows/version_info.rs");

fn main() {
    describe_programs(&[("blueteeth-tray", "Blueteeth tray icon")]);
}
