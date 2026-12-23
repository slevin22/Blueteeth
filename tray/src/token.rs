//! The service's window token: a random line the service writes at start to
//! `%ProgramData%\Blueteeth Window\window-token` as the Windows service
//! (readable by everyone signed in), or `%LOCALAPPDATA%\Blueteeth\window-token`
//! run as a program (`~/.local/share/blueteeth/window-token` on Linux). The tray sends it with its status
//! requests and puts it in the page address it opens. It is never logged.

// =============================================================================
// Imports
// =============================================================================

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

// =============================================================================
// Constants
// =============================================================================

/// The token file, in the data folder ([`crate::platform::data_dir`]).
const TOKEN_FILE: &str = "window-token";

// =============================================================================
// Public API
// =============================================================================

/// Where the token file is, given the value of `%LOCALAPPDATA%`. `None` when
/// that value is missing or empty.
#[must_use]
pub fn path_from(local_app_data: Option<OsString>) -> Option<PathBuf> {
    let base = PathBuf::from(local_app_data.filter(|v| !v.is_empty())?);
    Some(crate::rename::pick_data_dir(&base).join(TOKEN_FILE))
}

/// The token in a file's text: the first line, trimmed. `None` if empty.
#[must_use]
pub fn parse(contents: &str) -> Option<String> {
    let line = contents.lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// Reads the token from `path`. A missing, unreadable or empty file gives
/// `None`: the service isn't running.
#[must_use]
pub fn read_from(path: &Path) -> Option<String> {
    parse(&fs::read_to_string(path).ok()?)
}

/// Reads the current token from the usual place.
#[must_use]
pub fn read() -> Option<String> {
    read_from(&default_path()?)
}

/// The Windows service's token folder, under `%ProgramData%`.
const SERVICE_DIR: &str = "Blueteeth Window";

/// Where the Windows service writes the token, given `%ProgramData%`.
#[must_use]
pub fn service_path_from(program_data: Option<OsString>) -> Option<PathBuf> {
    let base = PathBuf::from(program_data.filter(|v| !v.is_empty())?);
    Some(base.join(SERVICE_DIR).join(TOKEN_FILE))
}

/// Where the Linux system service writes the token (its unit's
/// `RuntimeDirectory`, readable by everyone signed in).
pub const LINUX_SERVICE_DIR: &str = "/run/blueteeth-window";

/// Of the service's and the program run's token files, the one written
/// last (the service that's running now wrote it at start); the first
/// given if neither is there.
#[must_use]
pub fn newest(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .filter_map(|p| Some((fs::metadata(p).ok()?.modified().ok()?, p)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, p)| p.clone())
        .or_else(|| paths.first().cloned())
}

/// Where the service writes the token: on Windows the newer of the Windows
/// service's ([`service_path_from`] `%ProgramData%`) and a program run's
/// ([`path_from`] `%LOCALAPPDATA%`); elsewhere the newer of the system
/// service's ([`LINUX_SERVICE_DIR`]) and a program run's
/// (`~/.local/share/blueteeth/window-token`, [`crate::platform::data_dir`]).
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    if cfg!(windows) {
        let paths: Vec<PathBuf> = [
            service_path_from(std::env::var_os("ProgramData")),
            path_from(std::env::var_os("LOCALAPPDATA")),
        ]
        .into_iter()
        .flatten()
        .collect();
        newest(&paths)
    } else {
        let paths: Vec<PathBuf> = [
            Some(PathBuf::from(LINUX_SERVICE_DIR).join(TOKEN_FILE)),
            crate::platform::data_dir().map(|dir| dir.join(TOKEN_FILE)),
        ]
        .into_iter()
        .flatten()
        .collect();
        newest(&paths)
    }
}

/// `token` made safe to put in a query string (anything but letters, digits
/// and `-._~` becomes `%XX`).
#[must_use]
pub fn url_encode(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for byte in token.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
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
    fn the_newest_token_file_wins() {
        let dir = std::env::temp_dir().join(format!("bt-token-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (old, new, none) = (dir.join("old"), dir.join("new"), dir.join("none"));
        fs::write(&old, "a\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&new, "b\n").unwrap();
        assert_eq!(newest(&[old.clone(), new.clone()]), Some(new.clone()));
        assert_eq!(newest(&[new.clone(), old.clone()]), Some(new));
        assert_eq!(newest(&[none.clone(), old.clone()]), Some(old));
        assert_eq!(newest(std::slice::from_ref(&none)), Some(none));
        assert_eq!(
            service_path_from(Some(OsString::from("pd"))),
            Some(
                Path::new("pd")
                    .join("Blueteeth Window")
                    .join("window-token")
            )
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn path_is_built_from_the_env_value() {
        let path = path_from(Some(OsString::from("base"))).unwrap();
        assert_eq!(
            path,
            Path::new("base")
                .join(crate::rename::DATA_NAME)
                .join("window-token")
        );
        assert_eq!(path_from(None), None);
        assert_eq!(path_from(Some(OsString::new())), None);
    }

    #[test]
    fn parse_trims_and_rejects_empty() {
        assert_eq!(parse("abc123\r\n").as_deref(), Some("abc123"));
        assert_eq!(parse("  abc \n").as_deref(), Some("abc"));
        assert_eq!(parse("abc\nsecond").as_deref(), Some("abc"));
        assert_eq!(parse(""), None);
        assert_eq!(parse(" \r\n"), None);
    }

    #[test]
    fn read_from_handles_missing_empty_and_good_files() {
        let dir = std::env::temp_dir().join(format!("blueteeth-token-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("window-token");
        assert_eq!(read_from(&file), None); // missing
        fs::write(&file, "\n").unwrap();
        assert_eq!(read_from(&file), None); // empty
        fs::write(&file, "tok-en_1\r\n").unwrap();
        assert_eq!(read_from(&file).as_deref(), Some("tok-en_1"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn url_encode_keeps_safe_characters_only() {
        assert_eq!(url_encode("aZ09-._~"), "aZ09-._~");
        assert_eq!(url_encode("a+b/c="), "a%2Bb%2Fc%3D");
    }
}
