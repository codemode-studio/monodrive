//! Sorting a folder's files into folders, and naming a file by what it says.

use super::{Answer, Run, absolute, json};
use monodrive_core::{
    naming::{self, Style},
    ops::{Request, organize},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Where the files of `folder` would go, held for the request this is part
    /// of to confirm.
    Organize { folder: PathBuf },
    /// A name for the file at `path`, made of what it says.
    Suggest { path: PathBuf, style: Style },
}

#[derive(Serialize)]
struct Proposal {
    groups: Vec<Destination>,
    unplaced: usize,
}

#[derive(Serialize)]
struct Destination {
    folder: String,
    reason: String,
    /// The names of its files.
    items: Vec<String>,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Organize { folder } => {
                let proposal = organize::propose(absolute(&folder)?)?;
                let shown = Proposal {
                    groups: proposal.groups.iter().map(destination).collect(),
                    unplaced: proposal.unplaced,
                };
                let change = Request::Organize {
                    groups: proposal.groups,
                };
                run.hold(serde_json::to_string(&change).map_err(|e| e.to_string())?);
                json(&shown)
            }
            Self::Suggest { path, style } => json(&naming::suggest(&path, style)?),
        }
    }
}

fn destination(group: &organize::Group) -> Destination {
    Destination {
        folder: group.folder.to_string_lossy().into_owned(),
        reason: group.reason.clone(),
        items: group
            .items
            .iter()
            .map(|item| monodrive_core::paths::name(&item.path))
            .collect(),
    }
}
