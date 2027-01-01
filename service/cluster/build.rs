//! Gives this crate Blueteeth's version, which is the service's.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = "../Cargo.toml";
    println!("cargo:rerun-if-changed={manifest}");
    let text = std::fs::read_to_string(manifest)?;
    let version = text
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .ok_or("no version in service/Cargo.toml")?;
    println!("cargo:rustc-env=BLUETEETH_VERSION={version}");
    Ok(())
}
