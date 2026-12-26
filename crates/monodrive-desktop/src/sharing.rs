//! Sharing files through the platform: macOS's share menu, AirDrop's window,
//! who this Mac sends as and who can find it, plus the native file/folder
//! chooser used by LocalSend and AirDrop.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg_attr(target_os = "macos", path = "sharing/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "sharing/linux.rs")]
mod platform;

pub(crate) use platform::{choose_paths, open_airdrop_settings, read_airdrop, send_airdrop, share};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Discoverable {
    NoOne,
    ContactsOnly,
    Everyone,
}

#[derive(Serialize)]
pub(crate) enum Event {
    PickLocalSend { paths: Vec<PathBuf> },
}
