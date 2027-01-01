//! The Blueteeth window's server.

use std::sync::Arc;

use blueteeth::web::{http, token, Shared};
use log::{error, info, warn};

/// Opens `advanced.window_port`, makes the window tokens, writes the one for
/// everyone where the tray reads it and the administrators' where only they
/// do, and starts the web server, writing its port beside the token for the
/// tray. The service runs on without the window if that fails. Without the
/// port no token is written: a Blueteeth that runs already may have it, and
/// its token must stay.
pub(crate) fn start_window(shared: &Arc<Shared>) {
    let port = shared.config().settings.advanced.window_port;
    let listener = match http::open(port) {
        Ok(listener) => listener,
        Err(e) => return cant_serve(port, &e),
    };
    let tokens = http::Tokens::with(token::generate());
    if let Err(e) = token::write_admin(&tokens.administrators) {
        warn!("can't write the administrators' window token: {e}");
    }
    let path = token::default_path();
    match &path {
        Some(path) => {
            if let Err(e) = token::write(path, &tokens.everyone) {
                warn!("can't write the window token to {}: {e}", path.display());
            }
        }
        None => warn!("no place for the window token; the tray can't open the window"),
    }

    match http::start(shared.clone(), tokens, listener) {
        Ok(()) => {
            info!("Blueteeth window on http://127.0.0.1:{port}/");
            if let Some(path) = &path {
                if let Err(e) = token::write_port(path, port) {
                    warn!(
                        "can't write the window's port beside {}: {e}; the tray looks on {}",
                        path.display(),
                        http::DEFAULT_PORT
                    );
                }
            }
        }
        Err(e) => cant_serve(port, &e),
    }
}

fn cant_serve(port: u16, why: &std::io::Error) {
    error!(
        "can't serve the Blueteeth window on 127.0.0.1:{port}: {why}; change Settings \u{2192} \
         Advanced \u{2192} Window port in config.toml (advanced.window_port)"
    );
}
