use super::{Answer, Run, json};
use monodrive_core::{
    disk, entries, ops, paths, places,
    worktrees::{self, Git},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Runs `git -C <dir> ...` with clean env and timeout; returns raw stdout bytes.
    GitRun {
        dir: PathBuf,
        args: Vec<String>,
        timeout_seconds: Option<u64>,
    },
    /// Canonicalizes each path, keeping the OS error when one fails.
    Canonical {
        paths: Vec<PathBuf>,
    },
    /// Probes metadata and symlink status for each path.
    Probe {
        paths: Vec<PathBuf>,
    },
    /// Opens each link file non-blocking (<= 64 KB) for `.git`, `gitdir`, `commondir`.
    ReadLinks {
        paths: Vec<PathBuf>,
    },
    /// Immediate entry paths inside `dir`, keeping the OS error.
    DirEntries {
        dir: PathBuf,
    },
    /// Whether each path is an executable file.
    Executable {
        paths: Vec<PathBuf>,
    },
    /// Entries matching `query` from an already-running index, plus `suggested`'s `.git`.
    IndexGitFiles {
        query: String,
        limit: usize,
        suggested: Vec<PathBuf>,
    },
    Registered {
        store: places::Store,
    },
    Register {
        store: places::Store,
        repo: places::Registration,
    },
    ForgetRepo {
        store: places::Store,
        path: PathBuf,
    },
    Commands {
        store: places::Store,
    },
    Command {
        store: places::Store,
        name: String,
    },
    /// Holds the reviewed removal under the window's run id for `Confirm`.
    HoldRemoval {
        repo: PathBuf,
        path: PathBuf,
        confirmed: worktrees::Risk,
        with_folder: bool,
    },
}

#[derive(Serialize)]
enum Canon {
    Ok { path: String },
    NotFound { message: String },
    Err { message: String },
}

#[derive(Serialize)]
enum ProbeKind {
    Folder,
    File,
    Other,
    Missing { message: String },
    Err { message: String },
}

#[derive(Serialize)]
struct Probed {
    kind: ProbeKind,
    symlink: bool,
}

#[derive(Serialize)]
struct IndexHit {
    name: String,
    path: String,
}

#[derive(Serialize)]
struct IndexResult {
    entries: Vec<IndexHit>,
    error: Option<String>,
}

fn canonicalize_one(path: &Path) -> Canon {
    match paths::canonical(path) {
        Ok(real) => Canon::Ok {
            path: real.to_string_lossy().into_owned(),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Canon::NotFound {
            message: e.to_string(),
        },
        Err(e) => Canon::Err {
            message: e.to_string(),
        },
    }
}

fn probe_one(path: &Path) -> Probed {
    let symlink = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink());
    let kind = match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => ProbeKind::Folder,
        Ok(meta) if meta.is_file() => ProbeKind::File,
        Ok(_) => ProbeKind::Other,
        Err(e) if e.kind() == io::ErrorKind::NotFound => ProbeKind::Missing {
            message: e.to_string(),
        },
        Err(e) => ProbeKind::Err {
            message: e.to_string(),
        },
    };
    Probed { kind, symlink }
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::GitRun {
                dir,
                args,
                timeout_seconds,
            } => {
                let mut git: Git = run.desk.git()?;
                if let Some(secs) = timeout_seconds {
                    git.timeout = Duration::from_secs(secs);
                }
                worktrees::folder(&dir)?;
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                git.run(&dir, &arg_refs)
            }
            Self::Canonical { paths } => json(
                &paths
                    .iter()
                    .map(|p| canonicalize_one(p))
                    .collect::<Vec<_>>(),
            ),
            Self::Probe { paths } => json(&paths.iter().map(|p| probe_one(p)).collect::<Vec<_>>()),
            Self::ReadLinks { paths } => json(
                &paths
                    .iter()
                    .map(|p| worktrees::read_link_file(p))
                    .collect::<Vec<_>>(),
            ),
            Self::DirEntries { dir } => {
                let entries = std::fs::read_dir(&dir)
                    .map_err(|e| format!("{}: {e}", dir.display()))?
                    .flatten()
                    .map(|entry| entry.path().to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                json(&entries)
            }
            Self::Executable { paths } => json(
                &paths
                    .iter()
                    .map(|p| disk::executable(p))
                    .collect::<Vec<_>>(),
            ),
            Self::IndexGitFiles {
                query,
                limit,
                suggested,
            } => {
                let mut hits = Vec::new();
                let mut error = None;
                match run.desk.find(&query, limit) {
                    Some(Ok(found)) => {
                        hits.extend(found.into_iter().map(|entry| IndexHit {
                            name: entry.name,
                            path: entry.path.to_string_lossy().into_owned(),
                        }));
                    }
                    Some(Err(why)) => error = Some(why),
                    None => {}
                }
                for path in &suggested {
                    if let Ok(entry) = entries::entry_at(&path.join(".git")) {
                        hits.push(IndexHit {
                            name: entry.name,
                            path: entry.path.to_string_lossy().into_owned(),
                        });
                    }
                }
                json(&IndexResult {
                    entries: hits,
                    error,
                })
            }
            Self::Registered { store } => json(&store.repositories()?),
            Self::Register { store, repo } => {
                store.register_repository(repo)?;
                json(&true)
            }
            Self::ForgetRepo { store, path } => json(&store.forget_repository(&path)?),
            Self::Commands { store } => json(&store.commands()?),
            Self::Command { store, name } => json(&store.command(&name)?),
            Self::HoldRemoval {
                repo,
                path,
                confirmed,
                with_folder,
            } => {
                run.hold(ops::Request::RemoveWorktree {
                    repo,
                    path,
                    confirmed,
                    with_folder,
                });
                json(&true)
            }
        }
    }
}
