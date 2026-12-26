//! Where the user's own things are, and adding a repository.

use monodrive_core::disk;
use monodrive_core::overview::Env;
use monodrive_core::paths;
use monodrive_core::places;
use monodrive_core::worktrees::{self, Git};
use std::path::{Path, PathBuf};

pub(crate) fn register(folder: &Path) -> Result<(), String> {
    let store = user_store()?;
    let git = Git::find()?;
    worktrees::register(&git, &store, folder).map(|_| ())
}

fn user_store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn't locate Monodrive's data folder.".to_string())
}

pub(crate) fn overview_env() -> Result<Env, String> {
    let home = home_dir().ok_or_else(|| "Couldn't locate the home folder.".to_string())?;
    let trash =
        disk::home_trash().ok_or_else(|| "Couldn't locate the Trash folder.".to_string())?;
    Ok(Env {
        root: paths::startup_disk(),
        ..Env::new(home, trash, user_store()?)
    })
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
