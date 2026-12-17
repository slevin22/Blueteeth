//! Whether this PC is a Blueteeth server or a client (`docs/clustering.md`,
//! Clients): chosen when installing (`blueteeth-service --set-role`), kept in
//! a file beside the settings (`role`, one word), and never shared, so no
//! other server can change it. A client plays the devices sent to it and
//! runs the nodes it holds, and manages nothing: its window only shows
//! status, joins and leaves.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The role file's name, beside the settings file.
pub const ROLE_FILE: &str = "role";

/// What this PC is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Manages the nodes and settings (the default).
    Server,
    /// Uses Blueteeth without managing it.
    Client,
}

impl Role {
    /// The role file's text: `client`, else a server.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        if text.trim().eq_ignore_ascii_case("client") {
            Self::Client
        } else {
            Self::Server
        }
    }

    /// The word for the file, the state and the member item.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
        }
    }
}

static ROLE: OnceLock<Role> = OnceLock::new();

/// Where the role file is: beside the settings file.
#[must_use]
pub fn path() -> Option<PathBuf> {
    Some(crate::web::settings::default_path()?.with_file_name(ROLE_FILE))
}

/// This PC's role, read once (a server if there's no file).
#[must_use]
pub fn current() -> Role {
    *ROLE.get_or_init(|| {
        path()
            .and_then(|p| crate::private_files::read_to_string(&p).ok())
            .map_or(Role::Server, |text| Role::parse(&text))
    })
}

/// Whether this PC is a client.
#[must_use]
pub fn is_client() -> bool {
    current() == Role::Client
}

/// Writes `role` to the role file (the installer's `--set-role`); the
/// service reads it when it starts.
///
/// # Errors
/// Why not.
pub fn set(role: Role) -> Result<PathBuf, String> {
    let file = path().ok_or("no settings folder")?;
    if let Some(dir) = file.parent() {
        crate::private_files::create_dir(dir).map_err(|e| e.to_string())?;
    }
    crate::private_files::write_private(&file, format!("{}\n", role.word()).as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_role_file_says_client_or_it_is_a_server() {
        assert_eq!(Role::parse("client\n"), Role::Client);
        assert_eq!(Role::parse(" Client "), Role::Client);
        assert_eq!(Role::parse("server"), Role::Server);
        assert_eq!(Role::parse(""), Role::Server);
        assert_eq!(Role::parse("admin"), Role::Server);
        assert_eq!(Role::Client.word(), "client");
    }
}
