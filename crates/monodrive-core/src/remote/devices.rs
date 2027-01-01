//! Phones and cameras on USB, where the system lists them without mounting
//! them. Each opens as a read-only source of `remote`, so a device's file is
//! a `RemotePath` like a server's and never a local path. On Linux GVfs
//! mounts them, so they're `volumes` there and none are listed here.
//! docs/remote.md records why.

use crate::remote::RemoteError;
use crate::volumes::VolumeKind;
use std::sync::Arc;

#[cfg_attr(windows, path = "devices/windows.rs")]
#[cfg_attr(not(windows), path = "devices/none.rs")]
mod platform;
pub use platform::{Watch, watch};
#[cfg(any(test, feature = "test-support"))]
pub mod made_up;

/// The devices this computer has plugged in.
pub fn system() -> Arc<dyn Devices> {
    Arc::new(platform::System)
}

/// A phone or camera that's plugged in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// What its paths start with. The same device keeps it, wherever it's
    /// plugged in.
    pub id: String,
    pub name: String,
    pub kind: VolumeKind,
}

/// A file or folder on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// Seconds since the Unix epoch; 0 when the device doesn't say.
    pub modified: u64,
}

/// An open device. Paths are absolute, with `/` for the device itself. All of
/// it waits on USB, so call it off the UI thread.
pub trait Files: Send + Sync {
    fn find(&self, path: &str) -> Result<Item, RemoteError>;
    fn list(&self, folder: &str) -> Result<Vec<Item>, RemoteError>;
    /// Hands `take` the file's bytes in order from `offset`, until it says
    /// stop or the file ends.
    fn read(
        &self,
        path: &str,
        offset: u64,
        take: &mut dyn FnMut(&[u8]) -> Result<bool, RemoteError>,
    ) -> Result<(), RemoteError>;
    /// Whether it's still plugged in.
    fn alive(&self) -> bool;
}

/// The devices `remote::Connections` reaches.
pub trait Devices: Send + Sync {
    /// What's plugged in, by name. Can wait on the system, so call it off the
    /// UI thread.
    fn list(&self) -> Vec<Device>;
    fn open(&self, id: &str) -> Result<Box<dyn Files>, RemoteError>;
}

/// The id of the device the system knows by `key`, which can hold its serial
/// number: enough of a hash to tell devices apart.
#[cfg(windows)]
fn id_of(key: &str) -> String {
    let hash = blake3::hash(key.as_bytes()).to_hex();
    format!("usb-{}", &hash[..6])
}
