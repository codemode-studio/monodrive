use super::{Answer, Run, json};
use monodrive_core::{
    Origin, cloud, disk,
    ops::{self, Conflict, Done, JobKind, Request, State},
    remote::RemotePath,
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, path::PathBuf};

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
            } => super::archives::extract(archive, into, entries, stamp)?,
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

#[derive(Deserialize)]
pub(super) enum Ask {
    Submit { change: Change },
    Jobs,
    Origins { paths: Vec<PathBuf> },
    CloudDownload { path: PathBuf },
    CloudProgress { paths: Vec<PathBuf> },
    CloudRemove { path: PathBuf },
}

#[derive(Serialize)]
enum WireResult<'a> {
    Ok { path: Cow<'a, str> },
    Err { error: &'a str },
}

#[derive(Serialize)]
struct WireOutcomeItem<'a> {
    path: Cow<'a, str>,
    result: WireResult<'a>,
}

#[derive(Serialize)]
pub(super) struct WireOutcome<'a> {
    op: u64,
    title: &'a str,
    items: Vec<WireOutcomeItem<'a>>,
    interrupted: bool,
    job: bool,
}

impl<'a> From<&'a ops::Outcome> for WireOutcome<'a> {
    fn from(outcome: &'a ops::Outcome) -> Self {
        Self {
            op: outcome.op,
            title: &outcome.title,
            items: outcome
                .items
                .iter()
                .map(|item| WireOutcomeItem {
                    path: item.path.to_string_lossy(),
                    result: match &item.result {
                        Ok(path) => WireResult::Ok {
                            path: path.to_string_lossy(),
                        },
                        Err(error) => WireResult::Err { error },
                    },
                })
                .collect(),
            interrupted: outcome.interrupted,
            job: outcome.job,
        }
    }
}

#[derive(Serialize)]
enum WireDone<'a> {
    To { path: Cow<'a, str> },
    Erased,
    Skipped { reason: &'a str },
    Failed { reason: &'a str },
}

#[derive(Serialize)]
struct WireTask<'a> {
    source: Cow<'a, str>,
    done: Option<WireDone<'a>>,
    name: Option<&'a str>,
}

#[derive(Serialize)]
struct WireJob<'a> {
    id: u64,
    kind: JobKind,
    title: &'a str,
    origin: &'a Origin,
    into: Cow<'a, str>,
    state: State,
    tasks: Vec<WireTask<'a>>,
    bytes: u64,
    total_bytes: u64,
    started: u64,
    run: u64,
    undoable: bool,
}

impl<'a> From<&'a ops::Job> for WireJob<'a> {
    fn from(job: &'a ops::Job) -> Self {
        Self {
            id: job.id,
            kind: job.kind,
            title: &job.title,
            origin: &job.origin,
            into: job.into.to_string_lossy(),
            state: job.state,
            tasks: job
                .tasks
                .iter()
                .map(|task| WireTask {
                    source: task.source.to_string_lossy(),
                    done: task.done.as_ref().map(|done| match done {
                        Done::To(path) => WireDone::To {
                            path: path.to_string_lossy(),
                        },
                        Done::Erased => WireDone::Erased,
                        Done::Skipped(reason) => WireDone::Skipped { reason },
                        Done::Failed(reason) => WireDone::Failed { reason },
                    }),
                    name: task.name.as_deref(),
                })
                .collect(),
            bytes: job.bytes,
            total_bytes: job.total_bytes,
            started: job.started,
            run: job.run,
            undoable: job.undoable,
        }
    }
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Submit { change } => {
                let request = change.request()?;
                let outcome = run.with_client(|c| c.submit(Origin::Window, request))?;
                json(&WireOutcome::from(&outcome))
            }
            Self::Jobs => {
                let jobs = run.with_client(ops::Client::jobs)?;
                let wire: Vec<WireJob<'_>> = jobs.iter().map(WireJob::from).collect();
                json(&wire)
            }
            Self::Origins { paths } => {
                let origins = run.with_client(|c| c.origins(&paths))?;
                let wire: Vec<Option<Cow<'_, str>>> = origins
                    .iter()
                    .map(|origin| origin.as_ref().map(|p| p.to_string_lossy()))
                    .collect();
                json(&wire)
            }
            Self::CloudDownload { path } => json(&cloud::download(&path)?),
            Self::CloudProgress { paths } => {
                let states: Vec<cloud::Progress> =
                    paths.iter().map(|p| cloud::progress(p)).collect();
                json(&states)
            }
            Self::CloudRemove { path } => json(&cloud::remove_download(&path)?),
        }
    }
}
