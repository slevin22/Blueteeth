//! This PC's signing key, and signing a release with it (docs/ota.md §9, docs/releases.md).

use std::error::Error;
use std::path::PathBuf;

use blueteeth::signing;
use blueteeth::web::Shared;
use log::{error, info, warn};

/// `--make-signing-key [PUBLIC_KEY_COPY]`: makes the key if missing and
/// copies its public key where the firmware build reads it.
pub(crate) fn make_signing_key(copy: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let dir = signing::default_dir().ok_or("no folder for the firmware signing key")?;
    let created = signing::create_release(&dir)?;
    println!(
        "{} firmware signing key: {} (fingerprint {})",
        if created.made {
            "Made the"
        } else {
            "This PC already has its"
        },
        dir.join(signing::KEY_FILE).display(),
        signing::fingerprint(&created.public)
    );
    println!("Public key: {}", dir.join(signing::PUBLIC_FILE).display());
    let target = copy.or_else(|| {
        let cwd = std::env::current_dir().ok()?;
        cwd.ancestors()
            .take(4)
            .map(|d| d.join("firmware"))
            .find(|f| f.join("CMakeLists.txt").is_file())
            .map(|f| f.join("signing").join(signing::PUBLIC_FILE))
    });
    match target {
        Some(target) => {
            let written = signing::export_public(&created.public, &target)?;
            println!(
                "{} {}: commit it, then build the firmware; nodes take only updates signed by \
                 this key once they run that build.",
                if written {
                    "Copied it to"
                } else {
                    "Already in"
                },
                target.display()
            );
        }
        None => println!(
            "Copy it to firmware/signing/{} in the Blueteeth checkout (or run this from there), \
             then build the firmware.",
            signing::PUBLIC_FILE
        ),
    }
    Ok(())
}

/// Makes the firmware signing key at start-up if there's none.
pub(crate) fn ensure_signing_key(shared: &Shared) {
    let Some(dir) = shared.signing_dir() else {
        warn!(
            "no folder for the firmware signing key; updates to nodes on 0.11.13+ can't be signed"
        );
        return;
    };
    match signing::create(&dir) {
        Ok(created) if created.made => info!(
            "made this PC's firmware signing key in {} (fingerprint {})",
            dir.display(),
            signing::fingerprint(&created.public)
        ),
        Ok(created) => info!(
            "firmware updates are signed with this PC's key (fingerprint {})",
            signing::fingerprint(&created.public)
        ),
        Err(e) => error!("firmware signing key: {e}; updates to nodes on 0.11.13+ can't be signed"),
    }
}

/// `--sign-release-manifest FILE [INSTALLER...]`: signs a release manifest
/// with this PC's release signing key, writing the signatures into the file
/// (docs/releases.md). The installers named are put in it, with their sizes
/// and hashes, in place of any it had for the same system. `dev_key`: signs a
/// dev build with the dev key in that file instead.
pub(crate) fn sign_release_manifest(
    file: &std::path::Path,
    installers: &[String],
    dev_key: Option<&std::path::Path>,
) -> Result<(), Box<dyn Error>> {
    use blueteeth::updates::{self, Manifest};
    let key = match dev_key {
        Some(path) => signing::load_dev(path)?,
        None => {
            let dir = signing::default_dir().ok_or("no folder for the signing key")?;
            signing::load_release(&dir)?
        }
    };
    let text = std::fs::read_to_string(file)?;
    // Windows PowerShell starts a file with a byte order mark.
    let mut draft: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    for installer in installers {
        let path = std::path::Path::new(installer);
        let (system, described) = updates::describe_installer(path, &draft.version)?;
        draft.installers.insert(system, described);
    }
    if dev_key.is_some() && !updates::is_dev_build(&draft.version) {
        return Err(format!("the dev key is for dev builds, not for {}", draft.version).into());
    }
    let manifest = updates::sign_manifest(&serde_json::to_string(&draft)?, &key)?;
    let mut out = serde_json::to_string_pretty(&manifest)?;
    out.push('\n');
    std::fs::write(file, out)?;
    println!(
        "Signed {} (Blueteeth {}) with key {}",
        file.display(),
        manifest.version,
        signing::fingerprint(&key.public())
    );
    let built_in = match dev_key {
        Some(_) => updates::dev_key(),
        None => updates::embedded_key(),
    };
    if built_in != Some(key.public()) {
        println!("  Not the key built into Blueteeth: only servers that trust this one take it");
    }
    for system in [updates::WINDOWS, updates::RPM, updates::DEB] {
        match manifest.installers.get(system) {
            Some(i) => println!("  {system}: {} ({} bytes, {})", i.file, i.size, i.sha256),
            None => println!(
                "  {system}: none, so these servers can't be upgraded to it from the window"
            ),
        }
    }
    Ok(())
}
