use super::{Answer, Run, absolute, json};
use monodrive_core::{
    entries, ops, places,
    worktrees::{self, Git},
};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) enum Ask {
    Registered {
        store: places::Store,
    },
    Scan {
        store: places::Store,
        suggested: Vec<PathBuf>,
    },
    Status {
        path: PathBuf,
    },
    /// The common Git folder of the repository `path` is in.
    CommonDir {
        path: PathBuf,
    },
    /// What removing a worktree would take, with nothing held to confirm.
    Inspect {
        repo: PathBuf,
        path: PathBuf,
    },
    /// Holds the removal it answers with, for the user to confirm.
    Removal {
        repo: PathBuf,
        path: PathBuf,
    },
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Registered { store } => json(&store.repositories()?),
            Self::Scan { store, suggested } => {
                json(&worktrees::scan(&Git::find()?, &store, |words, limit| {
                    let mut found = run.desk.find(words, limit).unwrap_or(Ok(Vec::new()))?;
                    let own = suggested
                        .iter()
                        .map(|path| entries::entry_at(&path.join(".git")));
                    found.extend(own.flatten());
                    Ok(found)
                }))
            }
            Self::Status { path } => json(&worktrees::status(&Git::find()?, absolute(&path)?)?),
            Self::CommonDir { path } => {
                json(&worktrees::common_dir(&Git::find()?, absolute(&path)?)?.to_string_lossy())
            }
            Self::Inspect { repo, path } => json(&worktrees::removal(&Git::find()?, &repo, &path)?),
            Self::Removal { repo, path } => {
                let removal = worktrees::removal(&Git::find()?, &repo, &path)?;
                let answer = json(&removal)?;
                let common_dir = removal
                    .registration
                    .parent()
                    .and_then(Path::parent)
                    .filter(|dir| dir.is_absolute())
                    .map_or(repo, Path::to_path_buf);
                run.hold(ops::Request::RemoveWorktree {
                    repo: common_dir,
                    path: removal.worktree.path,
                    confirmed: removal.risk,
                    with_folder: removal.folder.is_some(),
                });
                Ok(answer)
            }
        }
    }
}
