//! Gives the Windows programs their version details.

include!("../packaging/windows/version_info.rs");

fn main() {
    describe_programs(&[("blueteeth-service", "Blueteeth service")]);
}
