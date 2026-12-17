//! The window token (gui-plan §1): a random secret made at each start and
//! written to `%LOCALAPPDATA%\Blueteeth\window-token`, where the tray reads it.
//! The tray opens the page with it after the `#`, and the page then holds
//! it in its session storage and sends it in a header; API calls without it
//! are refused. It is never logged.

// =============================================================================
// Imports
// =============================================================================

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// =============================================================================
// Constants
// =============================================================================

/// 64-bit words in a token: 256 bits.
const WORDS: usize = 4;

// =============================================================================
// Public API
// =============================================================================

/// A new random token: 64 lowercase hex digits.
///
/// No random-number crate: each word is a hash keyed by a fresh
/// [`RandomState`] (whose keys come from the operating system's random
/// source), over the time, the process ID and a counter.
#[must_use]
pub fn generate() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(WORDS * 16);
    for _ in 0..WORDS {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

/// Where the token file goes: `%LOCALAPPDATA%\Blueteeth\window-token` on
/// Windows (as the tray expects), `~/.local/share/blueteeth/window-token`
/// elsewhere. As the Windows service (LocalSystem), in
/// [`SERVICE_DIR`] under `%ProgramData%` instead, where everyone signed in
/// can read it (the window is theirs too; owner, 2026-12-17); as the Linux
/// system service, in the folder [`SHARED_DIR_VAR`] names, for the same
/// reason.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    if cfg!(windows) && crate::winservice::as_service() {
        let base = std::env::var_os("ProgramData").filter(|v| !v.is_empty())?;
        return Some(PathBuf::from(base).join(SERVICE_DIR).join("window-token"));
    }
    if let Some(dir) = shared_dir() {
        return Some(dir.join("window-token"));
    }
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("Blueteeth").join("window-token"))
    } else {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(home).join(".local/share/blueteeth/window-token"))
    }
}

/// The file beside the token (`path`) that holds the window's port, for
/// the tray: `window-port`, one line.
#[must_use]
pub fn port_path(path: &Path) -> PathBuf {
    path.with_file_name(PORT_FILE)
}

/// [`port_path`]'s name.
pub const PORT_FILE: &str = "window-port";

/// The Windows service's token folder, under `%ProgramData%` (the data
/// folder itself is private to the service).
pub const SERVICE_DIR: &str = "Blueteeth Window";

/// Set by the Linux system unit (`packaging/linux/blueteeth.service`): the
/// folder for the token and port, which everyone signed in may read (the
/// service's own data folder is private to its user).
pub const SHARED_DIR_VAR: &str = "BLUETEETH_WINDOW_DIR";

/// [`SHARED_DIR_VAR`]'s folder, when set (never on Windows).
fn shared_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    std::env::var_os(SHARED_DIR_VAR)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// In [`SHARED_DIR_VAR`]'s folder, `path` is made readable by everyone
/// (0644): the tray of whoever is signed in reads it.
fn share_if_shared(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if shared_dir().is_some_and(|dir| path.parent() == Some(dir.as_path())) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))?;
    }
    let _ = path;
    Ok(())
}

/// Writes `port` to [`port_path`] beside the token at `path`, as a private
/// file ([`crate::private_files::write_private`]).
///
/// # Errors
/// Any I/O error.
pub fn write_port(path: &Path, port: u16) -> io::Result<()> {
    let file = port_path(path);
    if let Some(dir) = file.parent() {
        crate::private_files::create_dir(dir)?;
    }
    crate::private_files::write_private(&file, format!("{port}\n").as_bytes())?;
    share_if_shared(&file)
}

/// Writes `token` to `path`, making its folder if needed: owner-only on
/// Unix (file 0600, folder 0700), as the other private files.
///
/// # Errors
/// Any I/O error.
pub fn write(path: &Path, token: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        if crate::winservice::as_service() {
            crate::private_files::readable_folder(dir).map_err(io::Error::other)?;
        } else {
            crate::private_files::create_dir(dir)?;
        }
    }
    crate::private_files::write_private(path, format!("{token}\n").as_bytes())?;
    share_if_shared(path)
}

/// Whether `given` is `token`, in time that doesn't depend on where they
/// differ (only on the length, which isn't secret).
#[must_use]
pub fn matches(given: &str, token: &str) -> bool {
    let (a, b) = (given.as_bytes(), token.as_bytes());
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;

    #[test]
    fn tokens_are_long_hex_and_distinct() {
        let tokens: HashSet<String> = (0..100).map(|_| generate()).collect();
        assert_eq!(tokens.len(), 100);
        for token in &tokens {
            assert_eq!(token.len(), 64);
            assert!(token
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        }
    }

    #[test]
    fn matching_is_exact() {
        assert!(matches("abc123", "abc123"));
        assert!(!matches("abc124", "abc123"));
        assert!(!matches("abc12", "abc123"));
        assert!(!matches("", ""), "an empty token never matches");
    }

    #[test]
    fn the_port_is_written_beside_the_token() {
        let dir = std::env::temp_dir().join(format!("blueteeth-port-{}", std::process::id()));
        let token = dir.join("window-token");
        assert_eq!(port_path(&token), dir.join("window-port"));
        write_port(&token, 47_900).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("window-port")).unwrap(),
            "47900\n"
        );
        write_port(&token, 47_800).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("window-port")).unwrap(),
            "47800\n"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_file_is_written() {
        let dir = std::env::temp_dir().join(format!("blueteeth-token-{}", std::process::id()));
        let path = dir.join("sub").join("window-token");
        write(&path, "abc").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "abc\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600, "the token is owner-only");
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
