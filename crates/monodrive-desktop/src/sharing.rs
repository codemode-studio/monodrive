//! The system's file chooser, and on macOS its share menu and AirDrop.

#[cfg_attr(target_os = "macos", path = "sharing/macos.rs")]
#[cfg_attr(target_os = "linux", path = "sharing/linux.rs")]
mod platform;

pub(crate) use platform::choose_paths;
#[cfg(target_os = "macos")]
pub(crate) use platform::{open_airdrop_settings, read_airdrop, send_airdrop, share};

#[cfg(target_os = "macos")]
use serde::Serialize;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) enum Discoverable {
    NoOne,
    ContactsOnly,
    Everyone,
}

#[cfg(target_os = "macos")]
#[derive(Serialize)]
pub(crate) enum Event {
    PickLocalSend { paths: Vec<PathBuf> },
}
