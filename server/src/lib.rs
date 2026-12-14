//! Raḥl OTA server.
//!
//! Devices download a small signed text manifest for their device and
//! channel, then the firmware file it names. CI uploads release files and
//! publishes manifests with a bearer token. All state is plain files under
//! `DATA_DIR`; see [`storage`] for the layout.

pub mod checkins;
pub mod clock;
pub mod config;
mod flash;
pub mod geo;
pub mod manifest;
mod page;
pub mod routes;
pub mod stats;
pub mod storage;

pub use config::Config;
pub use routes::{app, AppState};
