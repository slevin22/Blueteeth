//! The window's file tools (docs/gui-plan.md §9, "Pairings file, diagnostics
//! and reset"): their routes, and where the pairings file goes.
//!
//! - `POST /api/v1/pairings/export`, `POST /api/v1/pairings/import`
//!   ([`super::backup`]);
//! - `POST /api/v1/diagnostics` ([`super::diagnostics`]);
//! - `POST /api/v1/settings/reset` ([`super::reset`]).
//!
//! [`answer`] is the one hook in [`super::http`]: it runs after the host,
//! origin and token checks, so these need the window token like every other
//! API call. Diagnostics are answered as text for the window to download.
//! The pairings file (which holds keys, so is never downloaded) is written in
//! [`EXPORTS`] in the service's data folder (beside `config.toml`) under a
//! dated name (UTC), never over an existing file: ` (2)`, ` (3)`, … is added.

// =============================================================================
// Imports
// =============================================================================

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::backup::MAX_IMPORT_BODY;
use super::http::{refusable, Answer, MAX_BODY};
use super::pairing::Refused;
use super::time::rfc3339;
use super::Shared;
use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The folder in the service's data folder for exported files.
pub const EXPORTS: &str = "exports";

/// Most files tried with the same dated name before giving up.
const MAX_SAME_NAME: u32 = 999;

// An import may be bigger than any other request.
const _: () = assert!(MAX_IMPORT_BODY > MAX_BODY);

// =============================================================================
// Public API
// =============================================================================

/// Answers a request for one of the tools, or `None` if `path` isn't one.
/// `path` is without the query.
#[must_use]
pub fn answer(shared: &Shared, method: &str, path: &str, body: &[u8]) -> Option<Answer> {
    let result = match path {
        "/api/v1/pairings/export" => post(method, || shared.export_pairings_route(body)),
        "/api/v1/pairings/import" => post(method, || shared.import_pairings_route(body)),
        "/api/v1/diagnostics" => post(method, || Ok(shared.diagnostics(SystemTime::now()))),
        "/api/v1/settings/reset" => post(method, || shared.reset_settings()),
        _ => return None,
    };
    Some(refusable(result, 200))
}

/// Largest request body read for `url`: a pairings file to import may be
/// bigger than other requests.
#[must_use]
pub fn body_limit(url: &str) -> usize {
    let path = url.split_once('?').map_or(url, |(path, _)| path);
    if path == "/api/v1/pairings/import" {
        MAX_IMPORT_BODY
    } else {
        MAX_BODY
    }
}

/// Makes a new file `<stem>.<extension>` in `dir`, or `<stem> (2).<extension>`
/// and so on if that exists: never opens an existing file. Owner-only where
/// the system allows.
///
/// # Errors
/// An I/O error, or `AlreadyExists` after [`MAX_SAME_NAME`] tries.
pub fn create_new(dir: &Path, stem: &str, extension: &str) -> io::Result<(PathBuf, File)> {
    for n in 1..=MAX_SAME_NAME {
        let name = if n == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({n}).{extension}")
        };
        let path = dir.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "too many files with that name already",
    ))
}

/// Writes `bytes` to a new file, named as [`create_new`] does; one left
/// half-written is removed. Its path.
///
/// # Errors
/// Any I/O error.
pub fn write_new(dir: &Path, stem: &str, extension: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let (path, mut file) = create_new(dir, stem, extension)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// `YYYY-MM-DD` (UTC).
#[must_use]
pub fn date_stamp(time: SystemTime) -> String {
    rfc3339(time)[..10].to_owned()
}

/// `YYYY-MM-DD HHMM` (UTC).
#[must_use]
pub fn minute_stamp(time: SystemTime) -> String {
    let text = rfc3339(time);
    format!("{} {}{}", &text[..10], &text[11..13], &text[14..16])
}

/// The folder exported files are written to: [`EXPORTS`] beside the settings
/// file (`config_path`), made if missing, owner-only as the service's other
/// private files (0700 on Unix; on Windows it takes the data folder's
/// permissions).
///
/// # Errors
/// [`Refused`] (500) when there's no data folder, or it can't be used.
pub fn exports_dir(config_path: Option<&Path>) -> Result<PathBuf, Refused> {
    let failed = |text: String| Refused { status: 500, text };
    let dir = config_path
        .and_then(Path::parent)
        .ok_or_else(|| failed("There's no data folder to save the file in".into()))?
        .join(EXPORTS);
    if private_files::is_untrusted(&dir) {
        return Err(failed(format!(
            "{} isn't safe to use: another user owns it",
            dir.display()
        )));
    }
    private_files::create_dir(&dir)
        .map_err(|e| failed(format!("Couldn't make {}: {e}", dir.display())))?;
    Ok(dir)
}

// =============================================================================
// Helpers
// =============================================================================

fn post(method: &str, run: impl FnOnce() -> Result<Value, Refused>) -> Result<Value, Refused> {
    if method == "POST" {
        run()
    } else {
        Err(Refused {
            status: 405,
            text: "method not allowed".into(),
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn names_are_dated_and_never_reused() {
        let t = UNIX_EPOCH + Duration::from_secs(1_797_327_005); // 2026-12-15 09:30:05
        assert_eq!(date_stamp(t), "2026-12-15");
        assert_eq!(minute_stamp(t), "2026-12-15 0930");

        let dir = std::env::temp_dir().join(format!("blueteeth-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (first, _) = create_new(&dir, "Blueteeth x", "txt").unwrap();
        let (second, _) = create_new(&dir, "Blueteeth x", "txt").unwrap();
        let (third, _) = create_new(&dir, "Blueteeth x", "txt").unwrap();
        assert_eq!(first.file_name().unwrap(), "Blueteeth x.txt");
        assert_eq!(second.file_name().unwrap(), "Blueteeth x (2).txt");
        assert_eq!(third.file_name().unwrap(), "Blueteeth x (3).txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_go_in_the_data_folder() {
        let data = std::env::temp_dir().join(format!("blueteeth-exports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let dir = exports_dir(Some(&data.join("config.toml"))).unwrap();
        assert_eq!(dir, data.join(EXPORTS));
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(exports_dir(None).unwrap_err().status, 500);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn only_the_import_takes_a_big_body() {
        assert_eq!(body_limit("/api/v1/settings"), MAX_BODY);
        assert_eq!(body_limit("/api/v1/pairings/import"), MAX_IMPORT_BODY);
        assert_eq!(body_limit("/api/v1/pairings/import?x=1"), MAX_IMPORT_BODY);
    }

    #[test]
    fn the_tools_need_the_token_and_a_post() {
        use crate::web::http::{Incoming, Reply, Window};
        use crate::web::logs::LogRing;
        use crate::web::settings::Config;
        use std::sync::Arc;

        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let window = Window::new(shared, TOKEN.into(), 47_800);
        let ask = |method: &str, url: &str, token: Option<&str>, body: &str| {
            let mut headers = vec![("Host".to_owned(), "127.0.0.1:47800".to_owned())];
            if let Some(token) = token {
                headers.push(("X-Blueteeth-Token".into(), token.into()));
            }
            let request = Incoming {
                method: method.into(),
                url: url.into(),
                headers,
                body: body.as_bytes().to_vec(),
                body_too_large: false,
                passed_on: false,
            };
            match window.handle(&request) {
                Reply::Answer(answer) => {
                    let body: Value = serde_json::from_slice(&answer.body).unwrap();
                    (answer.status, body)
                }
                Reply::Events => panic!("expected an answer"),
            }
        };
        for url in [
            "/api/v1/pairings/export",
            "/api/v1/pairings/import",
            "/api/v1/diagnostics",
            "/api/v1/settings/reset",
        ] {
            assert_eq!(ask("POST", url, None, "{}").0, 401, "{url}");
            assert_eq!(ask("POST", url, Some("wrong"), "{}").0, 401, "{url}");
            assert_eq!(ask("GET", url, Some(TOKEN), "").0, 405, "{url}");
        }
        let (status, body) = ask("POST", "/api/v1/settings/reset", Some(TOKEN), "");
        assert_eq!(status, 200);
        assert_eq!(body["restart"], json!([]));
        let (status, body) = ask(
            "POST",
            "/api/v1/pairings/export",
            Some(TOKEN),
            r#"{"passphrase": "short"}"#,
        );
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("The passphrase needs at least 8 characters"))
        );
        let (status, _) = ask(
            "POST",
            "/api/v1/pairings/import",
            Some(TOKEN),
            r#"{"passphrase": "long enough", "file_base64": "not base64!"}"#,
        );
        assert_eq!(status, 400);
    }
}
