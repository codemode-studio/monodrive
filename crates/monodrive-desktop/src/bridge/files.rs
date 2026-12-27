//! What the system says about files.

use super::{Answer, json};
use monodrive_core::info::{self, Info};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// What the system says about each path itself, never a link's target.
    Infos { paths: Vec<PathBuf> },
}

#[derive(Serialize)]
enum Looked {
    Found { info: Box<Info> },
    Failed { why: String },
}

impl Ask {
    pub(super) fn answer(self) -> Answer {
        let Self::Infos { paths } = self;
        let look = |path: &PathBuf| match info::read(path) {
            Ok(info) => Looked::Found {
                info: Box::new(info),
            },
            Err(why) => Looked::Failed { why },
        };
        json(&paths.iter().map(look).collect::<Vec<_>>())
    }
}
