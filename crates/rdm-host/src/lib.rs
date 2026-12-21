//! `rdm-host`: a browser Native Messaging host for `rdm-core`.
//!
//! The browser extension in `extension/` starts this program and talks to it
//! over stdin/stdout. See [`proto`] for the messages and [`frame`] for the
//! wire format.
//!
//! Trust boundary: only the extension IDs listed in the installed manifest
//! can start the host (the browser enforces this). Web pages cannot talk to
//! it, but they can make the browser start a download, so the host keeps the
//! engine's `PublicOnly` network policy by default, saves only into folders
//! the user chose (the download folder, or one picked in the system folder
//! window), and sends cookies only to the origin they came from.

pub mod config;
pub mod frame;
pub mod host;
pub mod install;
pub mod proto;
pub mod relay;
pub mod system;

pub use config::HostConfig;
pub use host::{HostEnv, Hub, serve, serve_with};
