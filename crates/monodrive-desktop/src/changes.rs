use monodrive_core::{
    Origin, cloud, disk,
    ops::{self, Conflict, Done, JobKind, Request, State, Transfer},
    paths,
    remote::RemotePath,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
            } => crate::bridge::archives::extract(archive, into, entries, stamp)?,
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
    job_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct JobTask {
    pub(crate) name: String,
    pub(crate) status: &'static str,
    pub(crate) note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Job {
    pub(crate) upload: Option<PathBuf>,
    pub(crate) undo: Option<u64>,
    pub(crate) waiting: Option<String>,
    pub(crate) id: u64,
    pub(crate) run: u64,
    pub(crate) started: u64,
    pub(crate) kind: &'static str,
    pub(crate) origin_window: bool,
    pub(crate) agent: Option<String>,
    pub(crate) title: String,
    pub(crate) report: String,
    pub(crate) state: &'static str,
    pub(crate) bytes: u64,
    pub(crate) total: u64,
    pub(crate) progress: f32,
    pub(crate) caption: String,
    pub(crate) current_item: Option<String>,
    pub(crate) detail: String,
    pub(crate) detail_danger: bool,
    pub(crate) refused_cloud: Option<String>,
    pub(crate) error: String,
    pub(crate) tasks: Vec<JobTask>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct CloudUpdate {
    pub(crate) path: String,
    pub(crate) state: &'static str,
    pub(crate) error: String,
}

pub(crate) fn cloud_download(path: &Path) -> CloudUpdate {
    let text = path.display().to_string();
    match cloud::download(path) {
        Ok(cloud::Asked::Requested) => CloudUpdate {
            path: text,
            state: "running",
            error: String::new(),
        },
        Ok(cloud::Asked::Unneeded) => CloudUpdate {
            path: text,
            state: "done",
            error: String::new(),
        },
        Err(why) => CloudUpdate {
            path: text,
            state: "failed",
            error: short_reason(&why, path.parent()),
        },
    }
}

pub(crate) fn cloud_progress(paths: &[PathBuf]) -> Vec<CloudUpdate> {
    paths
        .iter()
        .map(|path| {
            let text = path.display().to_string();
            match cloud::progress(path) {
                cloud::Progress::Running => CloudUpdate {
                    path: text,
                    state: "running",
                    error: String::new(),
                },
                cloud::Progress::Done => CloudUpdate {
                    path: text,
                    state: "done",
                    error: String::new(),
                },
                cloud::Progress::Failed(why) => CloudUpdate {
                    path: text,
                    state: "failed",
                    error: short_reason(&why, path.parent()),
                },
            }
        })
        .collect()
}

pub(crate) fn cloud_remove(path: &Path) -> Result<String, String> {
    cloud::remove_download(path)?;
    Ok(format!("Removed the download of {}", quoted(path)))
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
        job_id: result.job.then_some(result.op),
    }
}

pub(crate) fn jobs(client: &mut ops::Client) -> Result<Vec<Job>, String> {
    Ok(client.jobs()?.into_iter().map(job_summary).collect())
}

pub(crate) fn job_summary(job: ops::Job) -> Job {
    let failure = job.tasks.iter().rev().find_map(|task| match &task.done {
        Some(Done::Failed(error)) => Some((task, error)),
        _ => None,
    });
    let waiting = if job.state == State::Waiting {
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
                Some(Done::Skipped(e)) => Some(e),
                _ => None,
            })
        })
        .cloned()
        .unwrap_or_default();
    let refused_cloud = match job.state {
        State::Failed | State::Interrupted => job.tasks.iter().find_map(|task| match &task.done {
            Some(Done::Failed(why)) => cloud::refused(why).map(|p| p.display().to_string()),
            _ => None,
        }),
        _ => None,
    };
    let (detail, detail_danger) = match job.state {
        State::Waiting => job
            .tasks
            .iter()
            .rev()
            .find(|task| task.done.is_some())
            .map(|task| {
                (
                    format!(
                        "{} is already in {}",
                        item_name(task),
                        folder_name(&job.into)
                    ),
                    false,
                )
            })
            .unwrap_or_default(),
        State::Failed | State::Interrupted => job
            .tasks
            .iter()
            .find_map(|task| match &task.done {
                Some(Done::Failed(why)) => Some(why),
                _ => None,
            })
            .map(|why| {
                let folders = job
                    .tasks
                    .iter()
                    .filter_map(|task| task.source.parent())
                    .chain([job.into.as_path()]);
                (short_reason(why, folders), true)
            })
            .unwrap_or_default(),
        _ => (String::new(), false),
    };
    let mut caption = Vec::new();
    if job.state.active() && job.total_bytes > 0 {
        caption.push(format!(
            "{} of {}",
            format_bytes(job.bytes),
            format_bytes(job.total_bytes)
        ));
    }
    if job.state.active() && matches!(job.kind, JobKind::Trash | JobKind::Erase) {
        let gone = match job.kind {
            JobKind::Erase => erased(&job),
            _ => ended(&job),
        };
        caption.push(format!(
            "{} of {}",
            grouped(gone as u64),
            items(job.tasks.len())
        ));
    }
    let (origin_window, agent) = match &job.origin {
        Origin::Window => (true, None),
        Origin::Agent { client } => {
            let name = client.clone().unwrap_or_else(|| "An agent".into());
            caption.push(name.clone());
            (false, Some(name))
        }
    };
    let now = current(&job);
    let current_item = now
        .filter(|_| job.tasks.len() > 1)
        .map(|ix| plain_name(&job.tasks[ix]));
    let (doing, done, _) = verbs(&job);
    let tasks = job
        .tasks
        .iter()
        .enumerate()
        .map(|(ix, task)| {
            let name = plain_name(task);
            let why = |raw: &str| {
                let folders = task.source.parent().into_iter().chain([job.into.as_path()]);
                let short = short_reason(raw, folders);
                short
                    .strip_prefix(&format!("{name}: "))
                    .unwrap_or(&short)
                    .to_string()
            };
            let (status, note) = match &task.done {
                Some(Done::To(_) | Done::Erased) => ("done", done.to_string()),
                Some(Done::Skipped(reason)) => ("skipped", why(reason)),
                Some(Done::Failed(reason)) => ("failed", why(reason)),
                None if now == Some(ix) => ("now", doing.to_string()),
                None if job.state.active() || job.state == State::Waiting => {
                    ("waiting", "Waiting".to_string())
                }
                None => ("left", "Not done".to_string()),
            };
            JobTask { name, status, note }
        })
        .collect();
    let title = job_title(&job);
    let report = job_report(&job);
    let progress = job_progress(&job);
    let kind = match job.kind {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
        JobKind::Trash => "trash",
        JobKind::Erase => "erase",
        JobKind::Compress => "compress",
        JobKind::Extract => "extract",
        JobKind::Worktree => "worktree",
        JobKind::Download => "download",
        JobKind::Upload => "upload",
    };
    Job {
        upload: (job.kind == JobKind::Upload).then_some(job.into),
        undo: job.undoable.then_some(job.run),
        waiting,
        id: job.id,
        run: job.run,
        started: job.started,
        kind,
        origin_window,
        agent,
        title,
        report,
        state: job.state.label(),
        bytes: job.bytes,
        total: job.total_bytes,
        progress,
        caption: caption.join(" · "),
        current_item,
        detail,
        detail_danger,
        refused_cloud,
        error,
        tasks,
    }
}

fn current(job: &ops::Job) -> Option<usize> {
    (job.state == State::Running)
        .then(|| job.tasks.iter().position(|task| task.done.is_none()))
        .flatten()
}

fn erased(job: &ops::Job) -> usize {
    job.tasks
        .iter()
        .filter(|task| task.done == Some(Done::Erased))
        .count()
}

fn ended(job: &ops::Job) -> usize {
    job.tasks.iter().filter(|task| task.done.is_some()).count()
}

fn verbs(job: &ops::Job) -> (&'static str, &'static str, &'static str) {
    match job.kind {
        JobKind::Move | JobKind::Trash => ("Moving", "Moved", "Stopped moving"),
        JobKind::Compress => ("Compressing", "Compressed", "Stopped compressing"),
        JobKind::Extract => ("Extracting", "Extracted", "Stopped extracting"),
        JobKind::Erase => ("Erasing", "Erased", "Stopped erasing"),
        JobKind::Worktree => ("Removing", "Removed", "Stopped removing"),
        JobKind::Copy | JobKind::Download | JobKind::Upload => {
            ("Copying", "Copied", "Stopped copying")
        }
    }
}

pub(crate) fn job_title(job: &ops::Job) -> String {
    if job.kind == JobKind::Erase {
        return match job.state {
            State::Completed => "Emptied the Trash",
            State::Cancelled => "Stopped emptying the Trash",
            _ => "Emptying the Trash",
        }
        .to_string();
    }
    let (doing, done, stopped) = verbs(job);
    let verb = match job.state {
        State::Completed => done,
        State::Cancelled => stopped,
        _ => doing,
    };
    if job.kind == JobKind::Compress {
        return match job.tasks.first() {
            Some(ops::Task {
                done: Some(Done::To(archive)),
                ..
            }) => format!("{verb} into {}", quoted(archive)),
            Some(task) if task.source != job.into => format!("{verb} {}", quoted(&task.source)),
            _ => format!("{verb} items in {}", folder_name(&job.into)),
        };
    }
    let what = match job.tasks.as_slice() {
        [one] => item_name(one),
        tasks => items(tasks.len()),
    };
    if job.kind == JobKind::Trash {
        return format!("{verb} {what} to the Trash");
    }
    if job.kind == JobKind::Worktree {
        return format!("{verb} {what}");
    }
    let on_server = |label: &Path| {
        let label = label.to_string_lossy();
        let (source, path) = label.split_once(':').unwrap_or((&label, ""));
        let name = path.rsplit('/').find(|part| !part.is_empty());
        (source.to_owned(), name.map(str::to_owned))
    };
    match job.transfer() {
        Some(Transfer::Upload) => match on_server(&job.into) {
            (source, Some(name)) => format!("{verb} {what} to {name} on {source}"),
            (source, None) => format!("{verb} {what} to {source}"),
        },
        Some(Transfer::Download) => {
            let source = job.tasks.first().map(|task| on_server(&task.source).0);
            let into = folder_name(&job.into);
            match source {
                Some(source) => format!("{verb} {what} from {source} to {into}"),
                None => format!("{verb} {what} to {into}"),
            }
        }
        None => format!("{verb} {what} to {}", folder_name(&job.into)),
    }
}

pub(crate) fn job_report(job: &ops::Job) -> String {
    if job.kind == JobKind::Erase {
        let (gone, all) = (erased(job), job.tasks.len());
        return match job.state {
            State::Cancelled => format!(
                "Stopped emptying the Trash. {gone} of {} erased for good.",
                items(all)
            ),
            _ if gone == all => format!("Erased {} for good", items(gone)),
            _ if gone == 0 => "Nothing in the Trash was erased.".to_string(),
            _ if all - gone == 1 => format!("Erased {} for good. 1 wasn't erased.", items(gone)),
            _ => format!(
                "Erased {} for good. {} weren't erased.",
                items(gone),
                grouped((all - gone) as u64)
            ),
        };
    }
    if job.kind == JobKind::Trash && job.state == State::Cancelled {
        let went = job
            .tasks
            .iter()
            .filter(|task| matches!(task.done, Some(Done::To(_))))
            .count();
        return format!(
            "Stopped moving to the Trash. {} of {} moved.",
            grouped(went as u64),
            items(job.tasks.len())
        );
    }
    let said = job_title(job);
    let trashed = job.tasks.iter().any(
        |task| matches!(&task.done, Some(Done::Failed(why)) if why.contains("went to the Trash")),
    );
    if job.state == State::Cancelled && trashed {
        format!("{said}. What was partway went to the Trash.")
    } else {
        said
    }
}

fn job_progress(job: &ops::Job) -> f32 {
    if job.total_bytes > 0 {
        (job.bytes as f32 / job.total_bytes as f32).clamp(0.0, 1.0)
    } else if job.tasks.is_empty() {
        1.0
    } else {
        (ended(job) as f32 / job.tasks.len() as f32).clamp(0.0, 1.0)
    }
}

fn item_name(task: &ops::Task) -> String {
    format!("\"{}\"", plain_name(task))
}

fn plain_name(task: &ops::Task) -> String {
    match &task.name {
        Some(name) => name.clone(),
        None => task.source.file_name().map_or_else(
            || task.source.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    }
}

pub(crate) fn quoted(path: &Path) -> String {
    format!("\"{}\"", paths::name(path))
}

fn folder_name(folder: &Path) -> String {
    folder.file_name().map_or_else(
        || paths::abbreviate(folder),
        |name| name.to_string_lossy().into_owned(),
    )
}

pub(crate) fn short_reason<'a>(why: &str, folders: impl IntoIterator<Item = &'a Path>) -> String {
    let mut text = why.to_string();
    let mut prefixes: Vec<String> = folders
        .into_iter()
        .map(|folder| {
            let mut s = folder.display().to_string();
            if !s.ends_with('/') {
                s.push('/');
            }
            s
        })
        .collect();
    prefixes.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for prefix in prefixes {
        text = text.replace(&prefix, "");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home = PathBuf::from(home);
        let prefix = format!("{}/", home.display());
        text = text.replace(&prefix, "~/");
    }
    text
}

pub(crate) fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (ix, ch) in s.chars().enumerate() {
        if ix > 0 && (s.len() - ix).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn format_bytes(size: u64) -> String {
    if size < 1_000 {
        return if size == 1 {
            "1 byte".into()
        } else {
            format!("{size} bytes")
        };
    }
    let bytes = size as f64;
    match size {
        1_000..1_000_000 => format!("{:.0} KB", bytes / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes / 1e6),
        _ => format!("{:.2} GB", bytes / 1e9),
    }
}

fn items(count: usize) -> String {
    match count {
        1 => "1 item".to_string(),
        n => format!("{} items", grouped(n as u64)),
    }
}

pub(crate) fn cleared() -> Changed {
    Changed {
        undo: None,
        title: "Cleared Recents".into(),
        paths: Vec::new(),
        error: String::new(),
        job: false,
        job_id: None,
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
            kind: JobKind::Copy,
            title: "Copy".into(),
            into: "/to".into(),
            state: State::Waiting,
            bytes: 0,
            total_bytes: 42,
            tasks: vec![
                task("/from/one", Some(Done::Skipped("skipped".into()))),
                task("/from/two", Some(Done::Failed("already exists".into()))),
                task("/from/three", None),
            ],
        });
        assert_eq!(job.waiting.as_deref(), Some("/to/two"));
        assert_eq!(job.error, "already exists");
        assert_eq!(job.detail, "\"two\" is already in to");
        assert!(!job.detail_danger);
        assert_eq!(job.title, "Copying 3 items to to");
        assert_eq!(job.tasks.len(), 3);
        assert_eq!(job.tasks[0].status, "skipped");
        assert_eq!(job.tasks[1].status, "failed");
        assert_eq!(job.tasks[2].status, "waiting");
    }

    #[test]
    fn running_job_reports_current_item_and_erase_counts() {
        let task = |path: &str, done| ops::Task {
            source: path.into(),
            name: None,
            done,
        };
        let job = job_summary(ops::Job {
            id: 7,
            run: 7,
            origin: Origin::Agent {
                client: Some("claude-code".into()),
            },
            started: 150,
            undoable: false,
            kind: JobKind::Erase,
            title: "Empty Trash".into(),
            into: "/Users/me/.Trash".into(),
            state: State::Running,
            bytes: 0,
            total_bytes: 0,
            tasks: vec![
                task("/Users/me/.Trash/a", Some(Done::Erased)),
                task("/Users/me/.Trash/b", None),
                task("/Users/me/.Trash/c", None),
            ],
        });
        assert_eq!(job.title, "Emptying the Trash");
        assert_eq!(job.caption, "1 of 3 items · claude-code");
        assert_eq!(job.current_item.as_deref(), Some("b"));
        assert_eq!(job.tasks[0].status, "done");
        assert_eq!(job.tasks[1].status, "now");
        assert_eq!(job.tasks[2].status, "waiting");
    }
}
