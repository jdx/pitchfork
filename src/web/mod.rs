mod guard;
pub(crate) mod routes;
mod server;
mod static_files;

pub use server::{serve, serve_api};

use std::sync::OnceLock;

static BASE_PATH: OnceLock<String> = OnceLock::new();

static WEB_PORT: OnceLock<u16> = OnceLock::new();

/// URL of the running web UI, derived from the actual bound address
/// (which may differ from settings due to port bumping).
static WEB_URL: OnceLock<String> = OnceLock::new();

pub fn port() -> Option<u16> {
    WEB_PORT.get().copied()
}

pub fn url() -> Option<String> {
    WEB_URL.get().cloned()
}

/// Origin (`https://host:port`, no path prefix) of the web UI when it
/// terminates TLS itself; `None` while it serves plain HTTP.
///
/// The reverse proxy only speaks plain HTTP to its backends, so when this is
/// set it redirects `pitchfork.<tld>` here instead of forwarding to the port.
static WEB_HTTPS_ORIGIN: OnceLock<String> = OnceLock::new();

pub fn https_origin() -> Option<String> {
    WEB_HTTPS_ORIGIN.get().cloned()
}

pub(crate) fn normalize_base_path(path: Option<&str>) -> crate::Result<String> {
    match path {
        None => Ok(String::new()),
        Some(p) => {
            let trimmed = p.trim().trim_matches('/');
            if trimmed.is_empty() {
                Ok(String::new())
            } else if !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                Err(miette::miette!(
                    "PITCHFORK_WEB_PATH must contain only alphanumeric characters, hyphens, or underscores, got: {trimmed:?}"
                ))
            } else {
                Ok(format!("/{trimmed}"))
            }
        }
    }
}
