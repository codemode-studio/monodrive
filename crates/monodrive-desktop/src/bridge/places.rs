//! The user's saved lists: favorites, searches, servers and recently opened
//! files, which `monodrive_core::places` keeps.

use super::{Answer, Run, json, search::Typed};
use monodrive_core::{
    places::{Place, RecentSearch, SavedSearch, Source, Store},
    search::Search,
    servers::{self, Prompt},
    volumes::Volume,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Everything the sidebar and the search field list.
    Lists {
        volumes: Vec<Volume>,
    },
    /// Pins a folder last, unless it's pinned.
    Pin {
        path: PathBuf,
        volumes: Vec<Volume>,
    },
    /// Pins folders, in order, before position `at`. All or none.
    PinBefore {
        paths: Vec<PathBuf>,
        at: usize,
        volumes: Vec<Volume>,
    },
    Unpin {
        path: PathBuf,
        volumes: Vec<Volume>,
    },
    /// Moves the favorite at `from` to `to`, whether it's available or not.
    MoveFavorite {
        from: usize,
        to: usize,
        volumes: Vec<Volume>,
    },
    /// Keeps a search by name. Saving one never runs it.
    SaveSearch {
        name: String,
        search: Typed,
    },
    RenameSearch {
        name: String,
        to: String,
    },
    RemoveSearch {
        name: String,
    },
    /// Remembers a search that ran.
    Searched {
        search: Typed,
    },
    ClearRecentSearches,
    /// What Connect to Server was given.
    Server {
        typed: String,
    },
    /// Mounts a share, and saves its address once it's connected.
    ConnectShare {
        address: String,
    },
    ForgetServer {
        address: String,
    },
    /// Saves an SSH source for `host` without connecting.
    AddRemote {
        host: String,
    },
    ForgetRemote {
        id: String,
    },
    /// Remembers that files were opened, the last one first.
    Opened {
        paths: Vec<PathBuf>,
    },
    ClearRecents,
}

#[derive(Serialize)]
struct Named {
    name: String,
    search: Typed,
}

#[derive(Serialize)]
struct Lists {
    favorites: Vec<Place>,
    searches: Vec<Named>,
    recent: Vec<Typed>,
    servers: Vec<String>,
    remotes: Vec<Source>,
}

impl Ask {
    pub(super) fn answer(self, store: &Store, run: &Run) -> Answer {
        match self {
            Self::Lists { volumes } => {
                return json(&Lists {
                    favorites: store.places(&volumes)?,
                    searches: store
                        .searches()?
                        .into_iter()
                        .map(|kept| Named {
                            name: kept.name,
                            search: Typed::reopened(&kept.query, kept.scope),
                        })
                        .collect(),
                    recent: store
                        .recent_searches()?
                        .into_iter()
                        .map(|kept| Typed::reopened(&kept.query, kept.scope))
                        .collect(),
                    servers: store.servers()?,
                    remotes: store.remotes()?,
                });
            }
            Self::Server { typed } => return json(&servers::server(&typed)?),
            Self::ConnectShare { address } => {
                let (_, at) = servers::connect(store, &address, &run.mount, |address| {
                    servers::mount(address, Prompt::Allow, &run.mount)
                })?;
                return json(&at);
            }
            Self::AddRemote { host } => return json(&store.add_remote(&host, None, None)?),
            Self::Pin { path, volumes } => {
                store.pin(&path, None, &volumes)?;
            }
            Self::PinBefore { paths, at, volumes } => store.pin_before(&paths, at, &volumes)?,
            Self::Unpin { path, volumes } => store.unpin(&path, &volumes)?,
            Self::MoveFavorite { from, to, volumes } => {
                let favorites = store.places(&volumes)?;
                let moved = favorites.get(from).ok_or("That favorite is gone.")?;
                store.move_favorite(&moved.favorite, to)?;
            }
            Self::SaveSearch { name, search } => {
                let (Search { scope, .. }, query) = search.runnable()?;
                store.save_search(SavedSearch { name, query, scope }, None)?;
            }
            Self::RenameSearch { name, to } => store.rename_search(&name, &to)?,
            Self::RemoveSearch { name } => store.remove_search(&name)?,
            Self::Searched { search } => {
                let (Search { scope, .. }, query) = search.runnable()?;
                store.searched(RecentSearch { query, scope })?;
            }
            Self::ClearRecentSearches => store.clear_recent_searches()?,
            Self::ForgetServer { address } => store.forget_server(&address)?,
            Self::ForgetRemote { id } => {
                store.forget_remote(&id)?;
            }
            Self::Opened { paths } => {
                for path in &paths {
                    store.opened(path)?;
                }
            }
            Self::ClearRecents => store.clear_recents()?,
        }
        json(&())
    }
}
