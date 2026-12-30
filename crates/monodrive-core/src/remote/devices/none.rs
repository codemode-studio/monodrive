//! Where no devices are listed.

use super::{Device, Devices, Files};
use crate::remote::RemoteError;

pub(super) struct System;

impl Devices for System {
    fn list(&self) -> Vec<Device> {
        Vec::new()
    }

    fn open(&self, id: &str) -> Result<Box<dyn Files>, RemoteError> {
        Err(RemoteError::UnknownSource(id.into()))
    }
}

pub struct Watch;

pub fn watch(_: impl Fn() + Send + Sync + 'static) -> std::io::Result<Watch> {
    Ok(Watch)
}
