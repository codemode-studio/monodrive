//! Finding copies of files under a folder, which `monodrive_core::storage`
//! does, and holding a cleanup of them until it's confirmed.

use super::{Answer, Run, allowed, json};
use crate::service::{Event, PagesEvent};
use monodrive_core::storage::{self, Duplicates, Group, Stop};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// The files of `least` bytes and up in `folder` that are the same as
    /// another.
    Duplicates { folder: PathBuf, least: u64 },
    /// What moving `trash`, of the `groups` a scan found, would do, held for the
    /// request this is part of to confirm.
    ReviewCopies {
        groups: Vec<Group>,
        trash: Vec<PathBuf>,
    },
}

#[derive(Serialize)]
struct Found {
    groups: Vec<Group>,
    files: u64,
    /// How many files and folders couldn't be read.
    unreadable: usize,
    /// How many cloud placeholders are the size of another file.
    away: usize,
    stopped: Option<Stop>,
}

#[derive(Serialize)]
struct Review {
    frees: u64,
    groups: Vec<Reviewed>,
}

#[derive(Serialize)]
struct Reviewed {
    keep: Vec<String>,
    trash: Vec<String>,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Duplicates { folder, least } => {
                let progress = run.scan();
                let report = storage::scan(allowed(&folder)?, &progress, None)?;
                let event = PagesEvent::DuplicatesReading;
                run.desk.replies.post(run.id, Event::Pages { event });
                let found = report.duplicates(&|size| size >= least, &progress, None);
                json(&Found {
                    files: report.root().usage.files,
                    unreadable: report.unreadable.len() + found.unreadable.len(),
                    away: found.not_downloaded.len(),
                    stopped: report.stopped.or(found.stopped),
                    groups: found.groups,
                })
            }
            Self::ReviewCopies { groups, trash } => {
                let found = Duplicates {
                    groups,
                    ..Duplicates::default()
                };
                let mut plan = found.cleanup(&trash)?;
                for copies in &mut plan.groups {
                    copies
                        .keep
                        .retain(|kept| kept.path.symlink_metadata().is_ok());
                }
                run.hold(serde_json::to_string(&plan.request()).map_err(|e| e.to_string())?);
                let shown = |copies: &[monodrive_core::ops::Seen]| {
                    let paths = copies.iter().map(|copy| copy.path.to_string_lossy());
                    paths.map(|path| path.into_owned()).collect()
                };
                json(&Review {
                    frees: plan.frees,
                    groups: plan
                        .groups
                        .iter()
                        .map(|copies| Reviewed {
                            keep: shown(&copies.keep),
                            trash: shown(&copies.trash),
                        })
                        .collect(),
                })
            }
        }
    }
}
