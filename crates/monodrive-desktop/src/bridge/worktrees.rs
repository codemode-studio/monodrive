//! Git's repositories and worktrees, as `monodrive_core::worktrees` finds them.

use super::{Answer, Run, json};
use monodrive_core::{
    entries,
    ops::Request,
    places::Store,
    worktrees::{self, Found, Git},
};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Every repository the index, `suggested` or the user's own list leads to.
    Scan {
        store: Store,
        suggested: Vec<PathBuf>,
    },
    Status {
        path: PathBuf,
    },
    /// What removing a worktree would take, held for the request this is part
    /// of to confirm.
    Removal {
        repo: PathBuf,
        path: PathBuf,
    },
    Register {
        store: Store,
        path: PathBuf,
    },
    Forget {
        store: Store,
        path: PathBuf,
    },
}

#[derive(Serialize)]
struct Scanned {
    #[serde(flatten)]
    found: Found,
    /// The common Git folders of the repositories the user added.
    registered: Vec<String>,
}

/// The Git a run asks, until the window dismisses it.
pub(super) fn git(run: &Run) -> Result<Git, String> {
    Ok(Git {
        until: Arc::clone(&run.progress),
        ..Git::find()?
    })
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Scan { store, suggested } => {
                let search = |query: &str, limit| {
                    let mut found = run.find(query, limit)?;
                    let named = suggested.iter().map(|path| path.join(".git"));
                    found.extend(named.filter_map(|path| entries::entry_at(&path).ok()));
                    Ok(found)
                };
                let found = git(run).map_or_else(
                    |why| Found {
                        problems: vec![why],
                        ..Found::default()
                    },
                    |git| worktrees::scan(&git, &store, search),
                );
                let registered = store.repositories().unwrap_or_default();
                json(&Scanned {
                    found,
                    registered: registered
                        .iter()
                        .map(|repo| repo.common_dir.to_string_lossy().into_owned())
                        .collect(),
                })
            }
            Self::Status { path } => json(&worktrees::status(&git(run)?, &path)?),
            Self::Removal { repo, path } => {
                let removal = worktrees::removal(&git(run)?, &repo, &path)?;
                let change = Request::RemoveWorktree {
                    repo,
                    path: removal.worktree.path.clone(),
                    confirmed: removal.risk.clone(),
                    with_folder: removal.folder.is_some(),
                };
                run.hold(serde_json::to_string(&change).map_err(|e| e.to_string())?);
                json(&removal)
            }
            Self::Register { store, path } => {
                worktrees::register(&git(run)?, &store, &path)?;
                json(&())
            }
            Self::Forget { store, path } => {
                store.forget_repository(&path)?;
                json(&())
            }
        }
    }
}
