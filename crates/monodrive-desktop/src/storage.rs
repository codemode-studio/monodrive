//! Where the user's own things are.

use monodrive_core::places;
use std::path::PathBuf;

pub(crate) fn user_store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn't locate Monodrive's data folder.".to_string())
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
