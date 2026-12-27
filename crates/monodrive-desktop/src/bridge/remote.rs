//! Saved SFTP servers, over the connections a desktop or an agent's session
//! keeps. What's asked of one runs on a thread of its own, so leaving a server
//! that hangs doesn't hold up the next.

use super::{Answer, Run, browse, json, lock};
use monodrive_core::{
    entries::{self, Kind, Sort},
    mcp::ToolError,
    places::Store,
    remote::{self, Connections, Preview, Previews, RemoteEntry, RemoteError, RemotePath},
    storage::Progress,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

/// How often a wait looks for a cancel.
const CHECK: Duration = Duration::from_millis(50);

/// `at` is `source:/path`, or `source:` for where the source starts.
#[derive(Deserialize)]
pub(super) enum Ask {
    /// Saves the server once it's connected.
    Connect {
        host: String,
        start: Option<String>,
    },
    /// Which of these are connected.
    Connected {
        ids: Vec<String>,
    },
    Disconnect {
        id: String,
    },
    /// Packed as the window draws it, or why it can't be listed.
    Folder {
        source: String,
        /// Empty for where the source starts.
        path: String,
        hidden: bool,
        sort: Sort,
        limit: usize,
    },
    /// What's there, links followed.
    Kind {
        at: String,
    },
    /// Downloads a file under `cache`, where it stays until the desktop closes.
    Fetch {
        at: String,
        cache: PathBuf,
    },
    /// Makes the folder `at`, or `name` in it.
    MakeFolder {
        at: String,
        name: Option<String>,
    },
    Rename {
        at: String,
        name: String,
    },
    List {
        at: String,
        offset: usize,
        limit: usize,
    },
    Stat {
        at: String,
    },
    /// How long the head is, the head, then the bytes.
    Read {
        at: String,
        offset: u64,
        limit: u32,
    },
}

/// The connections, and the files opened from them.
#[derive(Default)]
pub(super) struct Servers {
    pub(super) connections: OnceLock<Connections>,
    cache: Mutex<Option<Arc<Previews>>>,
    fetched: Mutex<Vec<Preview>>,
}

/// An answer whose error an agent gets with its code.
#[derive(Serialize)]
enum Tried<T> {
    Done { value: T },
    Refused { error: ToolError },
}

fn tried<T: Serialize>(done: Result<T, ToolError>) -> Answer {
    json(&match done {
        Ok(value) => Tried::Done { value },
        Err(error) => Tried::Refused { error },
    })
}

/// A path as it's shown, and as it is.
#[derive(Serialize)]
struct Named {
    shown: String,
    path: String,
}

impl From<&RemotePath> for Named {
    fn from(at: &RemotePath) -> Self {
        Self {
            shown: at.to_string(),
            path: at.path().to_owned(),
        }
    }
}

#[derive(Serialize)]
struct Item {
    name: String,
    kind: Kind,
    size: u64,
}

#[derive(Serialize)]
struct Page {
    path: String,
    items: Vec<Item>,
    more: bool,
    left_out: u64,
}

#[derive(Serialize)]
struct About {
    path: String,
    kind: Kind,
    size: u64,
    modified: u64,
    permissions: Option<u32>,
    link: Option<String>,
}

impl From<RemoteEntry> for About {
    fn from(entry: RemoteEntry) -> Self {
        Self {
            path: entry.path.to_string(),
            kind: entry.kind,
            size: entry.size,
            modified: entry.modified,
            permissions: entry.permissions,
            link: entry.link,
        }
    }
}

#[derive(Serialize)]
struct Part {
    path: String,
    size: u64,
}

/// Why a server couldn't connect, in the few words its row has room for.
fn short_reason(error: &RemoteError) -> &'static str {
    match error {
        RemoteError::HostKeyChanged(_) => "Host key changed",
        RemoteError::HostKeyUnknown(_) => "Host key not known",
        RemoteError::InteractiveAuth(_) => "Needs a key in ssh-agent",
        RemoteError::AuthFailed(..) => "Authentication failed",
        RemoteError::Unreachable(..) | RemoteError::Timeout(_) => "Didn't answer",
        RemoteError::NoSftp(_) => "No SFTP",
        RemoteError::UnknownSource(_) => "Not saved",
        _ => "Couldn't connect",
    }
}

fn row(entry: &RemoteEntry) -> browse::Row<'_> {
    browse::Row {
        kind: entry.kind,
        flags: 0,
        size: entry.size,
        modified: entry.modified,
        name: &entry.name,
        path: Some(entry.path.path()),
    }
}

impl Servers {
    fn folder(
        connections: &Connections,
        source: &str,
        path: &str,
        limit: usize,
    ) -> Result<(RemotePath, remote::Page), RemoteError> {
        let server = connections.connect(source)?;
        let at = if path.is_empty() {
            server.start()
        } else {
            server.realpath(path)
        }?;
        let page = server.list(&at, 0, limit)?;
        Ok((at, page))
    }

    fn fetch(
        &self,
        connections: &Connections,
        at: &str,
        root: &Path,
        progress: &Progress,
    ) -> Result<PathBuf, String> {
        let (server, at) = connections.at(at)?;
        let cache = {
            let mut cache = lock(&self.cache);
            match &*cache {
                Some(cache) => cache.clone(),
                None => cache
                    .insert(Arc::new(Previews::open(root, remote::PREVIEW_LIMIT)?))
                    .clone(),
            }
        };
        let meter = remote::Meter {
            copied: &Default::default(),
            cancel: progress.flag(),
        };
        let preview = cache.fetch(&server, &at, &meter)?;
        let path = preview.path.clone();
        if !progress.is_cancelled() {
            lock(&self.fetched).push(preview);
        }
        Ok(path)
    }

    fn work(&self, store: Store, ask: Ask, progress: &Progress) -> Answer {
        let connections = self
            .connections
            .get_or_init(|| Connections::new(store, remote::ssh::connector()));
        match ask {
            Ask::Connect { host, start } => tried(
                connections
                    .add(&host, start.as_deref(), || progress.is_cancelled())
                    .map_err(ToolError::from),
            ),
            Ask::Connected { ids } => {
                let open = |id: &String| connections.is_connected(id);
                json(&ids.into_iter().filter(open).collect::<Vec<_>>())
            }
            Ask::Disconnect { id } => json(&connections.disconnect(&id)),
            Ask::Folder {
                source,
                path,
                hidden,
                sort,
                limit,
            } => {
                let (at, mut page) = match Self::folder(connections, &source, &path, limit) {
                    Ok(found) => found,
                    Err(error) => {
                        let head = browse::Head {
                            refused: Some((short_reason(&error), error.into())),
                            ..browse::Head::default()
                        };
                        return browse::pack(&head, std::iter::empty());
                    }
                };
                if !hidden {
                    page.entries.retain(|entry| !entry.name.starts_with('.'));
                }
                entries::sort(&mut page.entries, sort);
                let head = browse::Head {
                    complete: Some(!page.more && page.left_out == 0),
                    path: at.path().to_owned(),
                    ..browse::Head::default()
                };
                browse::pack(&head, page.entries.iter().map(row))
            }
            Ask::Kind { at } => {
                let (server, at) = connections.at(&at)?;
                json(&server.follow(&at)?.kind)
            }
            Ask::Fetch { at, cache } => json(&self.fetch(connections, &at, &cache, progress)?),
            Ask::MakeFolder { at, name } => tried(make_folder(connections, &at, name.as_deref())),
            Ask::Rename { at, name } => tried(rename(connections, &at, &name)),
            Ask::List { at, offset, limit } => tried(list(connections, &at, offset, limit)),
            Ask::Stat { at } => {
                let entry = connections
                    .at(&at)
                    .and_then(|(server, at)| server.metadata(&at));
                tried(entry.map(About::from).map_err(ToolError::from))
            }
            Ask::Read { at, offset, limit } => {
                let read = connections.at(&at).and_then(|(server, at)| {
                    let (data, size) = server.read(&at, offset, limit.min(remote::MOST_READ))?;
                    let path = at.to_string();
                    Ok((Part { path, size }, data))
                });
                let (part, data) = match read {
                    Ok((part, data)) => (Ok(part), data),
                    Err(e) => (Err(e.into()), Vec::new()),
                };
                let head = tried(part)?;
                Ok([&(head.len() as u64).to_le_bytes(), &head[..], &data].concat())
            }
        }
    }

    pub(super) fn answer(self: &Arc<Self>, store: Store, ask: Ask, run: &Run) -> Answer {
        let (tell, told) = mpsc::channel();
        let (servers, progress) = (self.clone(), run.progress.clone());
        std::thread::spawn(move || {
            let _ = tell.send(servers.work(store, ask, &progress));
        });
        loop {
            match told.recv_timeout(CHECK) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if !run.progress.is_cancelled() => {}
                Err(RecvTimeoutError::Timeout) => return Err("Cancelled.".into()),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The desktop service failed.".into());
                }
            }
        }
    }
}

fn make_folder(
    connections: &Connections,
    at: &str,
    name: Option<&str>,
) -> Result<Named, ToolError> {
    let (server, at) = match name {
        Some(name) => {
            let at = RemotePath::parse(at)?.join(name)?;
            (connections.connect(at.source())?, at)
        }
        None => connections.at(at)?,
    };
    server.mkdir(&at)?;
    Ok(Named::from(&at))
}

fn rename(connections: &Connections, at: &str, name: &str) -> Result<(Named, Named), ToolError> {
    let (server, at) = connections.at(at)?;
    let to = at
        .parent()
        .ok_or_else(|| ToolError::invalid(format!("{at} has no name to change.")))?
        .join(name)?;
    server.rename(&at, &to)?;
    Ok((Named::from(&at), Named::from(&to)))
}

fn list(
    connections: &Connections,
    at: &str,
    offset: usize,
    limit: usize,
) -> Result<Page, ToolError> {
    let (server, at) = connections.at(at)?;
    let page = server.list(&at, offset, limit)?;
    let item = |entry: RemoteEntry| Item {
        name: entry.name,
        kind: entry.kind,
        size: entry.size,
    };
    Ok(Page {
        path: at.to_string(),
        items: page.entries.into_iter().map(item).collect(),
        more: page.more,
        left_out: page.left_out,
    })
}
