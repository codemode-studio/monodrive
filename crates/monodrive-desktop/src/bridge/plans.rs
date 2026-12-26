//! What a review holds until it's confirmed. Which change that is, and what the
//! user settled on, are Blood's (`app/core_plans.blood`).

use super::{Answer, Run, json};
use monodrive_core::{disk, ops, volumes::Volume};
use serde::Deserialize;
use std::{io::ErrorKind, path::Path};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Keeps a change for the request it's part of, unless the window already
    /// dismissed that.
    Hold { change: String },
    /// Hands over what's held for the request `token`, or for this one.
    TakeHeld { token: Option<u64> },
    /// What's in the Trash at home and on these volumes.
    TrashItems { volumes: Vec<Volume> },
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Hold { change } => {
                run.hold(change);
                json(&())
            }
            Self::TakeHeld { token } => json(&run.desk.replies.take(token.unwrap_or(run.id))),
            Self::TrashItems { volumes } => {
                let home = disk::home_trash().ok_or("Couldn't locate the Trash.")?;
                json(&trash_items(&home, &volumes)?)
            }
        }
    }
}

/// What's in the Trash `home` and those of `volumes`. Nothing has been trashed yet
/// where `home` is missing.
pub(super) fn trash_items(home: &Path, volumes: &[Volume]) -> Result<Vec<ops::TrashItem>, String> {
    let mut trashes = ops::trashes(home, volumes);
    match std::fs::symlink_metadata(home) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!(
                "{}: isn't the Trash folder it was, so nothing was erased.",
                home.display()
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => trashes.retain(|trash| trash != home),
        _ => {}
    }
    ops::trash_items(&trashes)
}
