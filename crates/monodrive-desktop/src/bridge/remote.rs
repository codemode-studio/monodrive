//! Saved SFTP servers, over the connections the desktop keeps. What's asked of one runs on a thread of its own, so leaving a server
//! that hangs doesn't hold up the next.

use super::{Answer, Run, browse, json, lock};
use monodrive_core::{
    entries::{self, Sort},
    places::Store,
    remote::{self, Connections, Preview, Previews, RemoteEntry, RemoteError, RemotePath},
    storage::Progress,
};
use serde::Deserialize;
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
    /// Makes the folder `name` in `at`.
    MakeFolder {
        at: String,
        name: String,
    },
    Rename {
        at: String,
        name: String,
    },
}

/// The connections, and the files opened from them.
#[derive(Default)]
pub(super) struct Servers {
    pub(super) connections: OnceLock<Connections>,
    cache: Mutex<Option<Arc<Previews>>>,
    fetched: Mutex<Vec<Preview>>,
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
            Ask::Connect { host, start } => {
                json(&connections.add(&host, start.as_deref(), || progress.is_cancelled())?)
            }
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
            Ask::MakeFolder { at, name } => {
                let made = RemotePath::parse(&at)?.join(&name)?;
                connections.connect(made.source())?.mkdir(&made)?;
                json(&made.path())
            }
            Ask::Rename { at, name } => {
                let at = RemotePath::parse(&at)?;
                let root = "Can't rename the root folder.";
                let to = at.parent().ok_or(root)?.join(&name)?;
                if to != at {
                    connections.connect(at.source())?.rename(&at, &to)?;
                }
                json(&to.path())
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
