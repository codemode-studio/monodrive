use crate::{browse, platform};
use monodrive_core::{entries, places, remote, servers};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Serialize)]
pub(crate) enum Connected {
    Smb { mount: PathBuf },
    Sftp { source: String },
}

#[derive(Deserialize, Serialize)]
pub(crate) enum Purpose {
    Open,
    Preview,
    Tab,
}

#[derive(Serialize)]
pub(crate) enum Opened {
    Folder {
        path: String,
        source: String,
        tab: bool,
    },
    Preview {
        local: PathBuf,
    },
    External,
}

#[derive(Serialize)]
pub(crate) enum Link {
    Connecting,
    Connected,
    Failed,
}

/// Why a server couldn't connect, in the few words its row has room for.
pub(crate) fn short_reason(error: &remote::RemoteError) -> &'static str {
    use remote::RemoteError;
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

pub(crate) struct Session {
    pub(crate) connections: remote::Connections,
    previews: Vec<remote::Preview>,
    cache: Option<remote::Previews>,
}

impl Session {
    pub(crate) fn user() -> Result<Self, String> {
        Ok(Self {
            connections: remote::Connections::user().ok_or("No support folder.")?,
            previews: Vec::new(),
            cache: None,
        })
    }

    pub(crate) fn open(
        &mut self,
        source: String,
        path: String,
        purpose: Purpose,
        cancel: &AtomicBool,
    ) -> Result<Opened, String> {
        let at = remote::RemotePath::new(&source, &path).map_err(String::from)?;
        let open = self.connections.connect(&source).map_err(String::from)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(remote::RemoteError::Cancelled.to_string());
        }
        let entry = open.follow(&at).map_err(String::from)?;
        if entry.kind == entries::Kind::Dir {
            return Ok(Opened::Folder {
                path,
                source,
                tab: matches!(purpose, Purpose::Tab),
            });
        }
        if matches!(purpose, Purpose::Tab) {
            return Err("Choose a folder to open in a new tab.".into());
        }
        let cache = match self.cache {
            Some(ref cache) => cache,
            None => self.cache.insert(remote::Previews::user()?),
        };
        let meter = remote::Meter {
            copied: &Default::default(),
            cancel,
        };
        let preview = cache.fetch(&open, &at, &meter).map_err(String::from)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(remote::RemoteError::Cancelled.to_string());
        }
        let result = if matches!(purpose, Purpose::Preview) {
            Opened::Preview {
                local: preview.path.clone(),
            }
        } else {
            platform::open(&preview.path)?;
            Opened::External
        };
        self.previews.push(preview);
        Ok(result)
    }

    pub(crate) fn list(
        &self,
        source: &str,
        path: &str,
        hidden: bool,
        sort: entries::Sort,
    ) -> Result<(String, browse::Listing), remote::RemoteError> {
        let server = self.connections.connect(source)?;
        let at = if path.is_empty() {
            server.start()
        } else {
            server.realpath(path)
        }?;
        let page = server.list(&at, 0, 20_000)?;

        Ok((at.path().to_owned(), browse::remote(page, hidden, sort)))
    }

    pub(crate) fn disconnect(&self, source: &str) {
        self.connections.disconnect(source);
    }

    pub(crate) fn connect(
        &self,
        store: &places::Store,
        typed: &str,
        cancel: &Arc<servers::Cancel>,
    ) -> Result<Connected, String> {
        let target = parse(typed)?;
        if cancel.is_cancelled() {
            return Err("Cancelled.".into());
        }
        match target {
            servers::Server::Smb(address) => mount_smb(store, &address, cancel),
            servers::Server::Sftp { host, start } => self
                .connections
                .add(&host, start.as_deref(), || cancel.is_cancelled())
                .map(|source| Connected::Sftp { source: source.id })
                .map_err(String::from),
        }
    }

    pub(crate) fn forget(&self, store: &places::Store, target: &str) -> Result<(), String> {
        if target.starts_with("smb://") {
            store.forget_server(target)?;
        } else {
            store.forget_remote(target)?;
            self.disconnect(target);
        }
        Ok(())
    }

    pub(crate) fn create_folder(
        &self,
        source: &str,
        folder: &str,
        name: &str,
    ) -> Result<String, String> {
        let dir = remote::RemotePath::new(source, folder).map_err(String::from)?;
        let created = dir.join(name).map_err(String::from)?;
        self.connections
            .connect(source)
            .and_then(|open| open.mkdir(&created))
            .map_err(String::from)?;
        Ok(created.path().to_owned())
    }

    pub(crate) fn rename(&self, source: &str, path: &str, name: &str) -> Result<String, String> {
        let from = remote::RemotePath::new(source, path).map_err(String::from)?;
        let parent = from.parent().ok_or("Can't rename the root folder.")?;
        let to = parent.join(name).map_err(String::from)?;
        if to == from {
            return Ok(from.path().to_owned());
        }
        self.connections
            .connect(source)
            .and_then(|open| open.rename(&from, &to))
            .map_err(String::from)?;
        Ok(to.path().to_owned())
    }
}

fn parse(typed: &str) -> Result<servers::Server, String> {
    let trimmed = typed.trim();
    let parsed = if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains('/') {
        servers::server(trimmed)?
    } else {
        servers::server(&format!("sftp://{trimmed}"))?
    };
    match parsed {
        servers::Server::Smb(address) => Ok(servers::Server::Smb(address)),
        servers::Server::Sftp { host, start } => {
            let checked = places::Source::new("server", &host, start.as_deref())?;
            Ok(servers::Server::Sftp {
                host: checked.host,
                start: checked.start,
            })
        }
    }
}

fn mount_smb(
    store: &places::Store,
    address: &str,
    cancel: &Arc<servers::Cancel>,
) -> Result<Connected, String> {
    let (_, mount) = servers::connect(store, address, cancel, |addr| {
        servers::mount(addr, servers::Prompt::Allow, cancel)
    })?;
    Ok(Connected::Smb { mount })
}
