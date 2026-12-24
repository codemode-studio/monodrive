use monodrive_core::{
    Origin, disk,
    ops::{self, Conflict, Request},
    remote::RemotePath,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(crate) enum Change {
    New {
        folder: PathBuf,
        name: String,
        file: bool,
        items: Vec<PathBuf>,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    PutBack {
        paths: Vec<PathBuf>,
    },
    Duplicate {
        paths: Vec<PathBuf>,
    },
    Transfer {
        paths: Vec<PathBuf>,
        into: PathBuf,
        cut: bool,
    },
    Download {
        source: String,
        paths: Vec<String>,
        into: PathBuf,
    },
    Upload {
        source: String,
        paths: Vec<PathBuf>,
        into: String,
    },
    Compress {
        paths: Vec<PathBuf>,
        make: monodrive_core::archives::Make,
    },
    Extract {
        archive: PathBuf,
        into: PathBuf,
        entries: Vec<String>,
        stamp: Option<String>,
    },
    Cancel {
        job: u64,
    },
    Continue {
        job: u64,
        resolution: Resolution,
    },
    UndoOf {
        op: u64,
    },
    Undo,
    Redo,
}

#[derive(Deserialize)]
pub(crate) enum Resolution {
    KeepBoth,
    Replace,
    Skip,
    Retry,
}

impl Change {
    pub(crate) fn request(self) -> Result<Request, String> {
        let conflict = Conflict::Stop;
        Ok(match self {
            Self::New {
                folder,
                name,
                file,
                items,
            } => {
                let path = if name.is_empty() {
                    // Its name is typed once it's there, as in Finder.
                    disk::free_name(&folder.join(if file { "untitled" } else { "untitled folder" }))
                } else {
                    disk::check_name(&name)?;
                    folder.join(name)
                };
                if file {
                    Request::NewFile { path }
                } else if items.is_empty() {
                    Request::NewFolder { path }
                } else {
                    Request::NewFolderWith { path, items }
                }
            }
            Self::Rename { path, name } => Request::Rename { path, name },
            Self::Trash { paths } => Request::Trash { paths },
            Self::PutBack { paths } => Request::PutBack { paths },
            Self::Duplicate { paths } => Request::Duplicate { paths },
            Self::Transfer {
                paths,
                into,
                cut: false,
            } => Request::Copy {
                paths,
                into,
                conflict,
            },
            Self::Transfer {
                paths,
                into,
                cut: true,
            } => Request::Move {
                paths,
                into,
                conflict,
            },
            Self::Download {
                source,
                paths,
                into,
            } => Request::Download {
                paths: paths
                    .iter()
                    .map(|path| RemotePath::new(&source, path))
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?,
                into,
                conflict,
            },
            Self::Upload {
                source,
                paths,
                into,
            } => Request::Upload {
                paths,
                into: RemotePath::new(&source, &into).map_err(|e| e.to_string())?,
                conflict,
            },
            Self::Compress { paths, make } => Request::Compress { paths, make },
            Self::Extract {
                archive,
                into,
                entries,
                stamp,
            } => crate::archive::extract(archive, into, entries, stamp)?,
            Self::Cancel { job } => Request::Cancel { job },
            Self::Continue { job, resolution } => Request::Retry {
                job,
                conflict: match resolution {
                    Resolution::KeepBoth => Some(Conflict::KeepBoth),
                    Resolution::Replace => Some(Conflict::Replace),
                    Resolution::Skip => Some(Conflict::Skip),
                    Resolution::Retry => None,
                },
            },
            Self::UndoOf { op } => Request::UndoOf { op },
            Self::Undo => Request::Undo,
            Self::Redo => Request::Redo,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct Changed {
    undo: Option<u64>,
    title: String,
    paths: Vec<PathBuf>,
    pub(crate) error: String,
    job: bool,
}

#[derive(Serialize)]
pub(crate) struct Job {
    upload: Option<PathBuf>,
    undo: Option<u64>,
    waiting: Option<String>,
    id: u64,
    title: String,
    state: &'static str,
    bytes: u64,
    total: u64,
    error: String,
}

pub(crate) fn client() -> Result<ops::Client, String> {
    let paths = ops::Paths::user().ok_or("Couldn’t locate the operation journal.")?;
    Ok(ops::Client::new(paths, monodrive_core::current_exe().ok()))
}

pub(crate) fn submit(client: &mut ops::Client, request: Request) -> Result<Changed, String> {
    let reversible = !matches!(
        request,
        Request::Undo
            | Request::UndoOf { .. }
            | Request::Redo
            | Request::Cancel { .. }
            | Request::Retry { .. }
    );
    Ok(outcome(client.submit(Origin::Window, request)?, reversible))
}

pub(crate) fn outcome(result: ops::Outcome, reversible: bool) -> Changed {
    let error = result.failures().take(3).collect::<Vec<_>>().join("\n");
    let paths: Vec<_> = result
        .items
        .into_iter()
        .filter_map(|item| item.result.ok())
        .filter(|p| p.to_str().is_some())
        .collect();
    Changed {
        undo: (reversible && !result.job && !paths.is_empty()).then_some(result.op),
        title: result.title,
        paths,
        error,
        job: result.job,
    }
}

pub(crate) fn jobs(client: &mut ops::Client) -> Result<Vec<Job>, String> {
    Ok(client.jobs()?.into_iter().map(job_summary).collect())
}

fn job_summary(job: ops::Job) -> Job {
    let failure = job.tasks.iter().rev().find_map(|task| match &task.done {
        Some(ops::Done::Failed(error)) => Some((task, error)),
        _ => None,
    });
    let waiting = if job.state == ops::State::Waiting {
        failure.and_then(|(task, _)| {
            let name = task
                .name
                .as_deref()
                .map(std::ffi::OsStr::new)
                .or_else(|| task.source.file_name())?;
            Some(job.into.join(name).display().to_string())
        })
    } else {
        None
    };
    let error = failure
        .map(|(_, e)| e)
        .or_else(|| {
            job.tasks.iter().find_map(|t| match &t.done {
                Some(ops::Done::Skipped(e)) => Some(e),
                _ => None,
            })
        })
        .cloned()
        .unwrap_or_default();
    Job {
        upload: (job.kind == ops::JobKind::Upload).then_some(job.into),
        undo: job.undoable.then_some(job.run),
        waiting,
        id: job.id,
        title: job.title,
        state: job.state.label(),
        bytes: job.bytes,
        total: job.total_bytes,
        error,
    }
}

pub(crate) fn cleared() -> Changed {
    Changed {
        undo: None,
        title: "Cleared Recents".into(),
        paths: Vec::new(),
        error: String::new(),
        job: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_names_the_conflicting_destination_not_the_next_source() {
        let task = |path: &str, done| ops::Task {
            source: path.into(),
            name: None,
            done,
        };
        let job = job_summary(ops::Job {
            id: 1,
            run: 1,
            origin: Origin::Window,
            started: 0,
            undoable: false,
            kind: ops::JobKind::Copy,
            title: "Copy".into(),
            into: "/to".into(),
            state: ops::State::Waiting,
            bytes: 0,
            total_bytes: 42,
            tasks: vec![
                task("/from/one", Some(ops::Done::Skipped("skipped".into()))),
                task(
                    "/from/two",
                    Some(ops::Done::Failed("already exists".into())),
                ),
                task("/from/three", None),
            ],
        });
        assert_eq!(job.waiting.as_deref(), Some("/to/two"));
        assert_eq!(job.error, "already exists");
    }
}
