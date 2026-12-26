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
                let index = run.desk.gate.running();
                json(&worktrees::scan(&Git::find()?, &store, |query, limit| {
                    let mut found =
                        index.map_or_else(|| Ok(Vec::new()), |index| index.find(query, limit))?;
                    let own = suggested
                        .iter()
                        .map(|path| entries::entry_at(&path.join(".git")));
                    found.extend(own.flatten());
                    Ok(found)
                }))
            }
            Self::Status { path } => json(&worktrees::status(&Git::find()?, absolute(&path)?)?),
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
