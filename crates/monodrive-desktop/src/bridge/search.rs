//! A search as the window has it, which `monodrive_core::search` reads.

use monodrive_core::search::{Looks, Scope, Search};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
pub(super) struct Typed {
    text: String,
    contents: bool,
    folder: Option<PathBuf>,
}

impl Typed {
    /// As it can run, with the text a kept one stores, or why it can't.
    pub(super) fn runnable(self) -> Result<(Search, String), String> {
        if self.folder.as_ref().is_some_and(|dir| !dir.is_absolute()) {
            return Err("Search needs an absolute folder path.".into());
        }
        let search = Search {
            text: self.text.trim().into(),
            looks: if self.contents {
                Looks::Contents
            } else {
                Looks::Names
            },
            scope: self.folder.map_or(Scope::Everywhere, Scope::Folder),
        };
        let stored = search.stored()?;
        if stored.is_empty() {
            return Err("Enter a name, text or filter to search for.".into());
        }
        Ok((search, stored))
    }

    /// What's kept as `stored`, ready to type and run again.
    pub(super) fn reopened(stored: &str, scope: Scope) -> Self {
        let search = Search::from_stored(stored, scope);
        Self {
            text: search.text,
            contents: search.looks == Looks::Contents,
            folder: match search.scope {
                Scope::Everywhere => None,
                Scope::Folder(folder) => Some(folder),
            },
        }
    }
}
