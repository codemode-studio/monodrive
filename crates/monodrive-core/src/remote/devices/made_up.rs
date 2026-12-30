//! Devices for tests: a folder on disk for each, so nothing asks for a real
//! phone.

use super::{Device, Devices, Files, Item};
use crate::remote::RemoteError;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

/// What's plugged in, which a test can change.
#[derive(Clone, Default)]
pub struct MadeUpDevices(Arc<Mutex<Vec<(Device, PathBuf)>>>);

impl MadeUpDevices {
    pub fn plug_in(&self, device: Device, holding: PathBuf) {
        self.with(|devices| devices.push((device, holding)));
    }

    pub fn unplug(&self, id: &str) {
        self.with(|devices| devices.retain(|(device, _)| device.id != id));
    }

    fn with<T>(&self, act: impl FnOnce(&mut Vec<(Device, PathBuf)>) -> T) -> T {
        act(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Devices for MadeUpDevices {
    fn list(&self) -> Vec<Device> {
        self.with(|devices| devices.iter().map(|(device, _)| device.clone()).collect())
    }

    fn open(&self, id: &str) -> Result<Box<dyn Files>, RemoteError> {
        let holding = self.with(|devices| {
            let found = devices.iter().find(|(device, _)| device.id == id);
            found.map(|(_, holding)| holding.clone())
        });
        Ok(Box::new(Open {
            holding: holding.ok_or_else(|| RemoteError::UnknownSource(id.into()))?,
            id: id.into(),
            devices: self.clone(),
        }))
    }
}

struct Open {
    id: String,
    holding: PathBuf,
    devices: MadeUpDevices,
}

impl Open {
    fn at(&self, path: &str) -> Result<PathBuf, RemoteError> {
        if !self.alive() {
            return Err(RemoteError::Disconnected(
                "the device was unplugged.".into(),
            ));
        }
        Ok(self.holding.join(path.trim_start_matches('/')))
    }
}

fn why(e: std::io::Error) -> RemoteError {
    match e.kind() {
        ErrorKind::NotFound => RemoteError::NotFound("no such file or folder.".into()),
        _ => RemoteError::Failed(e.to_string()),
    }
}

impl Files for Open {
    fn find(&self, path: &str) -> Result<Item, RemoteError> {
        let meta = std::fs::metadata(self.at(path)?).map_err(why)?;
        let modified = meta.modified().ok();
        Ok(Item {
            name: path.rsplit('/').next().unwrap_or_default().into(),
            folder: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: modified
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_secs()),
        })
    }

    fn list(&self, folder: &str) -> Result<Vec<Item>, RemoteError> {
        std::fs::read_dir(self.at(folder)?)
            .map_err(why)?
            .map(|entry| {
                let name = entry.map_err(why)?.file_name();
                self.find(&format!("{folder}/{}", name.to_string_lossy()))
            })
            .collect()
    }

    fn read(
        &self,
        path: &str,
        offset: u64,
        take: &mut dyn FnMut(&[u8]) -> Result<bool, RemoteError>,
    ) -> Result<(), RemoteError> {
        let mut file = std::fs::File::open(self.at(path)?).map_err(why)?;
        file.seek(SeekFrom::Start(offset)).map_err(why)?;
        let mut buffer = [0; 4096];
        loop {
            self.at(path)?;
            let got = file.read(&mut buffer).map_err(why)?;
            if got == 0 || !take(&buffer[..got])? {
                return Ok(());
            }
        }
    }

    fn alive(&self) -> bool {
        self.devices
            .list()
            .iter()
            .any(|device| device.id == self.id)
    }
}
